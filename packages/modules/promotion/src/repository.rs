//! Bounded chunked D1/SQLite repository (`<= 80` params/query) for promotion aggregates & rules.

use crate::decoders::{
    decode_campaign_budget_row, decode_campaign_budget_usage_row, decode_campaign_row,
    decode_materialized_discount_row, decode_promotion_row,
};
use crate::decoders_rules::decode_strategy_rule_row;
use crate::models::{
    CampaignBudgetRecord, CampaignBudgetUsageRecord, CampaignRecord,
    CatalogMaterializedDiscountRecord, PromotionAggregate, PromotionRecord,
    StoreStrategyRuleRecord,
};
use crate::repository_hydrate::{hydrate_aggregates, load_promos_by_code_hmacs, D1_IN_CHUNK};
use std::collections::HashMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{CampaignBudgetId, CampaignId, EngineError, PromotionId, ShopId};

pub struct PromotionRepository;

impl PromotionRepository {
    /// Loads active auto-promos plus code-matched promos (direct + batch) in `<= 80`-param batches.
    pub async fn list_active_candidates_for_eval(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        now_ms: i64,
        code_hmacs: &[String],
    ) -> Result<Vec<PromotionAggregate>, EngineError> {
        let mut promos_by_id: HashMap<PromotionId, PromotionRecord> = HashMap::new();
        let mut ordered_ids: Vec<PromotionId> = Vec::new();

        let auto_res = store
            .query_all(
                "SELECT * FROM promotions
                 WHERE shop_id = ? AND status = 'ACTIVE' AND is_automatic = 1 AND deleted_at_ms IS NULL
                   AND (starts_at_ms IS NULL OR starts_at_ms <= ?)
                   AND (ends_at_ms IS NULL OR ends_at_ms > ?)
                 ORDER BY priority DESC, id ASC
                 LIMIT 200",
                vec![shop_id.into(), now_ms.into(), now_ms.into()],
            )
            .await?;
        for row in &auto_res.rows {
            let rec = decode_promotion_row(row)?;
            if !promos_by_id.contains_key(&rec.id) {
                ordered_ids.push(rec.id.clone());
                promos_by_id.insert(rec.id.clone(), rec);
            }
        }

        if !code_hmacs.is_empty() {
            load_promos_by_code_hmacs(
                store,
                shop_id,
                code_hmacs,
                &mut promos_by_id,
                &mut ordered_ids,
            )
            .await?;
        }

        let ordered_promos: Vec<PromotionRecord> = ordered_ids
            .into_iter()
            .filter_map(|id| promos_by_id.remove(&id))
            .collect();
        hydrate_aggregates(store, shop_id, ordered_promos).await
    }

    pub async fn get_promotion_aggregate(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        promotion_id: &PromotionId,
    ) -> Result<Option<PromotionAggregate>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM promotions WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), promotion_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let rec = decode_promotion_row(&r)?;
        let mut aggs = hydrate_aggregates(store, shop_id, vec![rec]).await?;
        Ok(aggs.pop())
    }

    pub async fn get_campaign_with_budget(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        campaign_id: &CampaignId,
    ) -> Result<Option<(CampaignRecord, Option<CampaignBudgetRecord>)>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM campaigns WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), campaign_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let camp = decode_campaign_row(&r)?;
        let budget_row = store
            .query_one_opt(
                "SELECT * FROM campaign_budgets WHERE shop_id = ? AND campaign_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), campaign_id.into()],
            )
            .await?;
        let budget = budget_row
            .as_ref()
            .map(decode_campaign_budget_row)
            .transpose()?;
        Ok(Some((camp, budget)))
    }

    pub async fn list_active_strategy_rules(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<StoreStrategyRuleRecord>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM store_strategy_rules
                 WHERE shop_id = ? AND is_active = 1 AND deleted_at_ms IS NULL
                 ORDER BY priority ASC, id ASC
                 LIMIT 200",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_strategy_rule_row).collect()
    }

    pub async fn list_active_materialized_discounts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sales_channel_id: &str,
        currency_code: &str,
        variant_ids: &[String],
    ) -> Result<Vec<CatalogMaterializedDiscountRecord>, EngineError> {
        if variant_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in variant_ids.chunks(D1_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT * FROM catalog_materialized_discounts
                 WHERE shop_id = ? AND sales_channel_id = ? AND currency_code = ?
                   AND variant_id IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 3);
            params.push(shop_id.into());
            params.push(sales_channel_id.into());
            params.push(currency_code.into());
            for vid in chunk {
                params.push(vid.as_str().into());
            }
            let res = store.query_all(&sql, params).await?;
            for r in &res.rows {
                out.push(decode_materialized_discount_row(r)?);
            }
        }
        Ok(out)
    }

    pub async fn list_budget_usages_for_key(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        budget_ids: &[CampaignBudgetId],
        attr_value_hmac: &str,
    ) -> Result<HashMap<CampaignBudgetId, CampaignBudgetUsageRecord>, EngineError> {
        let mut out = HashMap::new();
        if budget_ids.is_empty() {
            return Ok(out);
        }
        for chunk in budget_ids.chunks(D1_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT * FROM campaign_budget_usages
                 WHERE shop_id = ? AND attribute_value_hmac = ? AND budget_id IN ({placeholders})
                   AND deleted_at_ms IS NULL"
            );
            let mut params = Vec::with_capacity(chunk.len() + 2);
            params.push(shop_id.into());
            params.push(attr_value_hmac.into());
            for bid in chunk {
                params.push(bid.as_str().into());
            }
            let res = store.query_all(&sql, params).await?;
            for r in &res.rows {
                let rec = decode_campaign_budget_usage_row(r)?;
                out.insert(rec.budget_id.clone(), rec);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::migrations::apply_migrations;
    use crate::repository_codes::CodeRepository;
    use crate::repository_quotes::QuoteRepository;
    use crate::test_sqlite::SqliteTestStore;
    use futures::executor::block_on;
    use storeos_kernel::db::SqlStmt;
    use storeos_kernel::extensions::StrategyAction;
    use storeos_kernel::types::{
        PaymentOfferQuoteId, PromotionAppMethodId, PromotionCodeId, PromotionRuleId,
        PromotionSetGroupId, PromotionTierSlabId, StrategyRuleId,
    };

    #[test]
    fn repository_roundtrips_16_tables_with_chunked_80_param_queries() {
        let store = SqliteTestStore::new();
        block_on(apply_migrations(&store, 1_000)).expect("migrations");
        let shop_a = ShopId::new();
        let shop_b = ShopId::new();

        let cid = CampaignId::new();
        let bid = CampaignBudgetId::new();
        block_on(store.exec_batch_atomic(vec![
            SqlStmt::new(
                "INSERT INTO campaigns (id, shop_id, name, campaign_identifier, restore_budget_on_return, created_at_ms, updated_at_ms) VALUES (?, ?, 'MegaSale', 'mega-sale', 1, 10, 10)",
                vec![(&cid).into(), (&shop_a).into()],
            ),
            SqlStmt::new(
                "INSERT INTO campaign_budgets (id, shop_id, campaign_id, budget_type, currency_code, limit_minor, used_minor, created_at_ms, updated_at_ms) VALUES (?, ?, ?, 'SPEND', 'INR', 500000, 0, 10, 10)",
                vec![(&bid).into(), (&shop_a).into(), (&cid).into()],
            ),
        ]))
        .expect("campaign seeded");

        let mut stmts = Vec::new();
        let mut first_pid: Option<PromotionId> = None;
        for idx in 0..105 {
            let pid = PromotionId::new();
            if first_pid.is_none() {
                first_pid = Some(pid.clone());
            }
            let amid = PromotionAppMethodId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO promotions (id, shop_id, campaign_id, code, code_hmac, promo_type, status, is_automatic, starts_at_ms, ends_at_ms, created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, 'STANDARD', 'ACTIVE', 1, 500, 5000, 10, 10)",
                vec![
                    (&pid).into(),
                    (&shop_a).into(),
                    (&cid).into(),
                    format!("AUTO_{idx}").into(),
                    format!("hmac_{idx}").into(),
                ],
            ));
            stmts.push(SqlStmt::new(
                "INSERT INTO promotion_application_methods (id, shop_id, promotion_id, calc_kind, target_type, rate_bps, created_at_ms, updated_at_ms) VALUES (?, ?, ?, 'PERCENTAGE', 'ORDER', 1000, 10, 10)",
                vec![(&amid).into(), (&shop_a).into(), (&pid).into()],
            ));
            if stmts.len() >= 80 {
                block_on(store.exec_batch_atomic(std::mem::take(&mut stmts))).expect("batch insert");
            }
        }
        if !stmts.is_empty() {
            block_on(store.exec_batch_atomic(stmts)).expect("final insert");
        }

        let pid0 = first_pid.expect("first pid");
        let rid = PromotionRuleId::new();
        let sgid = PromotionSetGroupId::new();
        let tsid = PromotionTierSlabId::new();
        let pcid = PromotionCodeId::new();
        let srid = StrategyRuleId::new();
        let qid = PaymentOfferQuoteId::new();
        let action_json = serde_json::to_string(&StrategyAction::SuppressCod).expect("json");
        block_on(store.exec_batch_atomic(vec![
            SqlStmt::new(
                "INSERT INTO promotion_rules (id, shop_id, promotion_id, scope, attribute, operator, created_at_ms) VALUES (?, ?, ?, 'RULE', 'customer_group', 'IN', 10)",
                vec![(&rid).into(), (&shop_a).into(), (&pid0).into()],
            ),
            SqlStmt::new(
                "INSERT INTO promotion_rule_values (id, shop_id, promotion_rule_id, value, created_at_ms) VALUES ('rv1', ?, ?, 'vip', 10)",
                vec![(&shop_a).into(), (&rid).into()],
            ),
            SqlStmt::new(
                "INSERT INTO promotion_set_groups (id, shop_id, promotion_id, group_key, packager_key, min_value, filter_rules_json, created_at_ms) VALUES (?, ?, ?, 'g1', 'COUNT', 2, 'null', 10)",
                vec![(&sgid).into(), (&shop_a).into(), (&pid0).into()],
            ),
            SqlStmt::new(
                "INSERT INTO promotion_tier_slabs (id, shop_id, promotion_id, slab_kind, min_val, calc_kind, value, created_at_ms) VALUES (?, ?, ?, 'QUANTITY', 5, 'PERCENT_BPS', 1500, 10)",
                vec![(&tsid).into(), (&shop_a).into(), (&pid0).into()],
            ),
            SqlStmt::new(
                "INSERT INTO promotion_codes (id, shop_id, promotion_id, code_hmac, code_masked, status, usage_limit, created_at_ms, updated_at_ms) VALUES (?, ?, ?, 'batch_hmac_1', 'VI****01', 'UNUSED', 1, 10, 10)",
                vec![(&pcid).into(), (&shop_a).into(), (&pid0).into()],
            ),
            SqlStmt::new(
                "INSERT INTO store_strategy_rules (id, shop_id, name, rule_kind, match_mode, conditions_json, action_json, priority, created_at_ms, updated_at_ms) VALUES (?, ?, 'RTO COD', 'PAYMENT_CUSTOMIZATION', 'ALL', '[]', ?, 15, 10, 10)",
                vec![(&srid).into(), (&shop_a).into(), action_json.into()],
            ),
            SqlStmt::new(
                "INSERT INTO payment_offer_quotes (id, shop_id, promotion_id, order_or_cart_id, instrument_fingerprint_hmac, quote_hmac, eligible_base_minor, offer_discount_minor, cashback_minor, currency_code, status, expires_at_ms, created_at_ms, updated_at_ms) VALUES (?, ?, ?, 'cart_1', 'fp1', 'qh1', 100000, 5000, 0, 'INR', 'QUOTED', 999999, 10, 10)",
                vec![(&qid).into(), (&shop_a).into(), (&pid0).into()],
            ),
        ]))
        .expect("child entities");

        let candidates_a = block_on(PromotionRepository::list_active_candidates_for_eval(
            &store,
            &shop_a,
            1_000,
            &["batch_hmac_1".to_string()],
        ))
        .expect("load candidates a");
        assert_eq!(candidates_a.len(), 105);
        let p0_agg = candidates_a
            .iter()
            .find(|a| a.promotion.id == pid0)
            .expect("find pid0");
        assert!(p0_agg.campaign_restore_on_return);
        assert_eq!(p0_agg.rules.len(), 1);
        assert_eq!(p0_agg.rules.first().expect("r").values, vec!["vip"]);
        assert_eq!(p0_agg.set_groups.len(), 1);
        assert_eq!(p0_agg.tier_slabs.len(), 1);

        assert_eq!(
            block_on(PromotionRepository::list_active_strategy_rules(&store, &shop_a))
                .expect("strat")
                .len(),
            1
        );
        assert!(block_on(CodeRepository::find_code_by_hmac(&store, &shop_a, "batch_hmac_1"))
            .expect("code")
            .is_some());
        assert!(block_on(QuoteRepository::find_quote_by_id(&store, &shop_a, &qid))
            .expect("quote")
            .is_some());

        let candidates_b = block_on(PromotionRepository::list_active_candidates_for_eval(
            &store, &shop_b, 1_000, &[],
        ))
        .expect("load candidates b");
        assert!(candidates_b.is_empty());
    }
}
