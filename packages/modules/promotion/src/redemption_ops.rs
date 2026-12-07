//! Atomic D1 two-phase checkout promotion usage reservation (`CLAIMED -> COMMITTED | RELEASED`)
//! and idempotent split-order cancellation / post-delivery return reversals.

use crate::errors::{ensure_occ_updated, PromotionModuleError};
use crate::models::{
    BudgetType, PromotionRedemptionRecord, PromotionRedemptionReversalRecord, RedemptionStatus,
};
use crate::models_requests::{ClaimCheckoutRequest, ReverseRedemptionRequest};
use crate::redemption_ops_claim::{claim_promotions_for_checkout_impl, guard_claim_write};
use crate::redemption_ops_claim_sql::{compute_budget_minor_delta, resolve_budget_attr_value};
use crate::redemption_ops_rev::reverse_or_cancel_redemption_impl;
use crate::repository::PromotionRepository;
use crate::repository_codes::CodeRepository;
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, PromotionId, PromotionRedemptionId, RequestContext};
use storeos_mod_common::{commit_with_outbox, OutboxMutation};

const MAX_RELEASE_PER_BATCH: usize = 12;

pub struct RedemptionOps;

impl RedemptionOps {
    pub async fn claim_promotions_for_checkout(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: ClaimCheckoutRequest,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<Vec<PromotionRedemptionRecord>, EngineError> {
        claim_promotions_for_checkout_impl(store, sink, ctx, req, hmac_pepper, now_ms).await
    }

    pub async fn commit_claimed_promotions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_or_cart_id: &str,
        order_id: &str,
        now_ms: i64,
    ) -> Result<Vec<PromotionRedemptionRecord>, EngineError> {
        guard_claim_write(ctx, "update")?;
        let existing = CodeRepository::list_redemptions_for_order_or_cart(
            store,
            &ctx.shop_id,
            order_or_cart_id,
            None,
        )
        .await?;
        let mut committed = Vec::new();
        let mut stmts = Vec::new();
        let mut red_update_indices = Vec::new();
        let mut promo_ids = HashSet::new();

        for mut r in existing {
            if r.status == RedemptionStatus::Committed {
                committed.push(r);
                continue;
            }
            if r.status != RedemptionStatus::Claimed {
                continue;
            }
            promo_ids.insert(r.promotion_id.clone());
            red_update_indices.push(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE promotion_redemptions SET status = 'COMMITTED', version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND status = 'CLAIMED' AND version = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&r.id).into(), r.version.into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE promotions SET used_count = used_count + 1,
                        usage_claims_count = MAX(0, usage_claims_count - 1),
                        version = CASE WHEN changes() = 1 THEN version + 1 ELSE NULL END,
                        updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&r.promotion_id).into()],
            ));
            if let Some(pcid) = &r.promotion_code_id {
                stmts.push(SqlStmt::new(
                    "UPDATE promotion_codes
                     SET status = CASE WHEN used_count + 1 >= usage_limit THEN 'USED' ELSE 'UNUSED' END,
                         used_count = used_count + 1,
                         usage_claims_count = MAX(0, usage_claims_count - 1),
                         used_order_id = ?, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ?",
                    vec![order_id.into(), now_ms.into(), (&ctx.shop_id).into(), pcid.into()],
                ));
            }
            r.status = RedemptionStatus::Committed;
            r.version = r.version.saturating_add(1);
            committed.push(r);
        }

        if !stmts.is_empty() {
            let ordered_pids: Vec<PromotionId> = promo_ids.into_iter().collect();
            for pid in &ordered_pids {
                stmts.push(SqlStmt::new(
                    "UPDATE payment_offer_quotes SET status = 'CONSUMED', version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND order_or_cart_id = ? AND promotion_id = ? AND status = 'LOCKED'",
                    vec![now_ms.into(), (&ctx.shop_id).into(), order_or_cart_id.into(), pid.into()],
                ));
            }
            let res = commit_with_outbox(
                store,
                sink,
                ctx,
                stmts,
                OutboxMutation::named(
                    "promotion.redemption.committed",
                    serde_json::json!({ "shop_id": ctx.shop_id, "order_id": order_id }),
                ),
                now_ms,
            )
            .await?;
            for idx in red_update_indices {
                ensure_occ_updated(
                    res.get(idx).map_or(0, |x| x.rows_affected),
                    "PromotionRedemption",
                    order_or_cart_id,
                )?;
            }
        }
        Ok(committed)
    }

    pub async fn release_or_revoke_promotions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_or_cart_id: &str,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_claim_write(ctx, "update")?;
        let claimed: Vec<PromotionRedemptionRecord> =
            CodeRepository::list_redemptions_for_order_or_cart(store, &ctx.shop_id, order_or_cart_id, None)
                .await?
                .into_iter()
                .filter(|r| r.status == RedemptionStatus::Claimed)
                .collect();
        if claimed.is_empty() {
            return Ok(0);
        }

        let attr_rows = store
            .query_all(
                "SELECT id, customer_id, customer_identity_hmac, card_alias_hmac
                 FROM promotion_redemptions
                 WHERE shop_id = ? AND order_or_cart_id = ? AND status = 'CLAIMED'",
                vec![(&ctx.shop_id).into(), order_or_cart_id.into()],
            )
            .await?;
        type AttrTriple = (Option<String>, Option<String>, Option<String>);
        let mut attrs_by_id: HashMap<String, AttrTriple> = HashMap::with_capacity(attr_rows.rows.len());
        for row in &attr_rows.rows {
            if let Some(id) = row.get("id").and_then(|v| v.as_str()) {
                attrs_by_id.insert(
                    id.to_string(),
                    (
                        row.get("customer_id").and_then(|v| v.as_str()).map(str::to_string),
                        row.get("customer_identity_hmac").and_then(|v| v.as_str()).map(str::to_string),
                        row.get("card_alias_hmac").and_then(|v| v.as_str()).map(str::to_string),
                    ),
                );
            }
        }

        let mut released_total = 0_usize;
        for chunk in claimed.chunks(MAX_RELEASE_PER_BATCH) {
            let mut stmts = Vec::new();
            let mut red_indices = Vec::new();
            for r in chunk {
                let agg = PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, &r.promotion_id).await?;
                red_indices.push((stmts.len(), r.id.as_str().to_string()));
                stmts.push(SqlStmt::new(
                    "UPDATE promotion_redemptions SET status = 'RELEASED', version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND status = 'CLAIMED' AND version = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&r.id).into(), r.version.into()],
                ));
                stmts.push(SqlStmt::new(
                    "UPDATE promotions
                     SET usage_claims_count = CASE WHEN changes() = 1 THEN MAX(0, usage_claims_count - 1) ELSE NULL END,
                         version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&r.promotion_id).into()],
                ));
                if let Some(a) = &agg
                    && let Some(budget) = &a.campaign_budget
                {
                    let restore = compute_budget_minor_delta(
                        budget,
                        &r.currency_code,
                        r.claimed_discount_minor,
                        r.fx_rate_ppm,
                    )?;
                    stmts.push(SqlStmt::new(
                        "UPDATE campaign_budgets SET used_minor = MAX(0, used_minor - ?), version = version + 1, updated_at_ms = ?
                         WHERE shop_id = ? AND id = ?",
                        vec![restore.into(), now_ms.into(), (&ctx.shop_id).into(), (&budget.id).into()],
                    ));
                    if matches!(budget.budget_type, BudgetType::UseByAttribute | BudgetType::SpendByAttribute)
                        && let Some((cid, chmac, card)) = attrs_by_id.get(r.id.as_str())
                        && let Ok((attr_val, _)) = resolve_budget_attr_value(
                            budget.attribute_key.as_deref(),
                            cid.as_deref(),
                            chmac.as_deref(),
                            card.as_deref(),
                        )
                    {
                        stmts.push(SqlStmt::new(
                            "UPDATE campaign_budget_usages
                             SET used_minor = MAX(0, used_minor - ?), version = version + 1, updated_at_ms = ?
                             WHERE shop_id = ? AND budget_id = ? AND attribute_value_hmac = ? AND deleted_at_ms IS NULL",
                            vec![restore.into(), now_ms.into(), (&ctx.shop_id).into(), (&budget.id).into(), attr_val.into()],
                        ));
                    }
                }
                if let Some(pcid) = &r.promotion_code_id {
                    stmts.push(SqlStmt::new(
                        "UPDATE promotion_codes
                         SET status = CASE WHEN usage_limit = 1 THEN 'UNUSED' ELSE status END,
                             usage_claims_count = MAX(0, usage_claims_count - 1),
                             held_cart_id = NULL, held_until_ms = NULL,
                             version = version + 1, updated_at_ms = ?
                         WHERE shop_id = ? AND id = ?",
                        vec![now_ms.into(), (&ctx.shop_id).into(), pcid.into()],
                    ));
                }
            }
            let res = commit_with_outbox(
                store,
                sink,
                ctx,
                stmts,
                OutboxMutation::named(
                    "promotion.redemption.released",
                    serde_json::json!({ "shop_id": ctx.shop_id, "count": chunk.len() }),
                ),
                now_ms,
            )
            .await?;
            for (idx, rid_str) in red_indices {
                ensure_occ_updated(res.get(idx).map_or(0, |x| x.rows_affected), "PromotionRedemption", &rid_str)?;
            }
            released_total = released_total.saturating_add(chunk.len());
        }
        let _ = PromotionRedemptionId::new;
        let _ = PromotionModuleError::Conflict { message: String::new() };
        Ok(released_total)
    }

    pub async fn reverse_or_cancel_redemption(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: ReverseRedemptionRequest,
        now_ms: i64,
    ) -> Result<PromotionRedemptionReversalRecord, EngineError> {
        reverse_or_cancel_redemption_impl(store, sink, ctx, req, now_ms).await
    }
}
