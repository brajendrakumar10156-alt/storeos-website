//! D1/SQLite repository extensions for `PriceList`, `PricePreference`, `CurrencyPricingRule`,
//! and EU Omnibus 30d `price_histories`.

use crate::decoders::{
    decode_curr_rule_row, decode_price_history_row, decode_price_list_row,
    decode_price_list_rule_row, decode_price_pref_row,
};
use crate::models::{
    CurrencyPricingRuleDto, PriceHistoryEntryDto, PriceListDto, PriceListRuleDto,
    PricePreferenceDto,
};
use crate::repository::{append_in_clause, PricingRepository, D1_IN_CHUNK, OMNIBUS_30D_MS};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{
    CurrencyCode, EngineError, PriceListId, PriceSetId, ProductId, ShopId,
};
use storeos_mod_common::{dedup_typed_ids, row_i64, row_typed_id};

impl PricingRepository {
    pub async fn find_price_list_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &PriceListId,
    ) -> Result<Option<PriceListDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, title, description, list_type, status, precedence_priority, merge_allowed,
                        starts_at_ms, ends_at_ms, rules_count, metadata_json, version, created_at_ms, updated_at_ms
                 FROM price_lists WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        let Some(ref map) = row else {
            return Ok(None);
        };
        let list = decode_price_list_row(map)?;
        let hydrated = Self::hydrate_price_lists(store, shop_id, vec![list]).await?;
        Ok(hydrated.into_iter().next())
    }

    pub async fn fetch_price_lists(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        active_only: bool,
    ) -> Result<Vec<PriceListDto>, EngineError> {
        let mut sql = String::from(
            "SELECT id, shop_id, title, description, list_type, status, precedence_priority, merge_allowed,
                    starts_at_ms, ends_at_ms, rules_count, metadata_json, version, created_at_ms, updated_at_ms
             FROM price_lists WHERE shop_id = ? AND deleted_at_ms IS NULL",
        );
        if active_only {
            sql.push_str(" AND status = 'ACTIVE'");
        }
        sql.push_str(" ORDER BY precedence_priority DESC, created_at_ms DESC, id ASC");
        let rows = store.query_all(&sql, vec![shop_id.into()]).await?.rows;
        let mut lists = Vec::with_capacity(rows.len());
        for r in &rows {
            lists.push(decode_price_list_row(r)?);
        }
        Self::hydrate_price_lists(store, shop_id, lists).await
    }

    async fn hydrate_price_lists(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        mut lists: Vec<PriceListDto>,
    ) -> Result<Vec<PriceListDto>, EngineError> {
        if lists.is_empty() {
            return Ok(lists);
        }
        let ids: Vec<PriceListId> = lists.iter().map(|l| l.id.clone()).collect();
        let mut rules_map: HashMap<String, Vec<PriceListRuleDto>> = HashMap::new();
        let mut prods_map: HashMap<String, Vec<ProductId>> = HashMap::new();

        for chunk in ids.chunks(D1_IN_CHUNK) {
            let mut r_sql = String::from(
                "SELECT id, shop_id, price_list_id, attribute, values_json, updated_at_ms
                 FROM price_list_rules WHERE shop_id = ? AND deleted_at_ms IS NULL",
            );
            let mut r_params: Vec<SqlValue> = vec![shop_id.into()];
            append_in_clause(&mut r_sql, "price_list_id", chunk, &mut r_params);
            for r in &store.query_all(&r_sql, r_params).await?.rows {
                let dto = decode_price_list_rule_row(r)?;
                rules_map
                    .entry(dto.price_list_id.as_str().to_string())
                    .or_default()
                    .push(dto);
            }

            let mut p_sql = String::from(
                "SELECT price_list_id, product_id FROM price_list_products WHERE shop_id = ?",
            );
            let mut p_params: Vec<SqlValue> = vec![shop_id.into()];
            append_in_clause(&mut p_sql, "price_list_id", chunk, &mut p_params);
            for r in &store.query_all(&p_sql, p_params).await?.rows {
                let pl_id: PriceListId = row_typed_id(r, "price_list_id")?;
                let prod_id: ProductId = row_typed_id(r, "product_id")?;
                prods_map
                    .entry(pl_id.as_str().to_string())
                    .or_default()
                    .push(prod_id);
            }
        }

        for list in &mut lists {
            list.rules = rules_map.remove(list.id.as_str()).unwrap_or_default();
            list.product_ids = prods_map.remove(list.id.as_str()).unwrap_or_default();
        }
        Ok(lists)
    }

    pub async fn fetch_price_preferences(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<PricePreferenceDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT id, shop_id, attribute, value, is_tax_inclusive, default_tax_bps, updated_at_ms
                 FROM price_preferences WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY updated_at_ms DESC",
                vec![shop_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_price_pref_row(r)?);
        }
        Ok(out)
    }

    pub async fn fetch_currency_pricing_rules(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<CurrencyPricingRuleDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT id, shop_id, currency_code, charm_ending_minor, fx_margin_bps, is_enabled, updated_at_ms
                 FROM currency_pricing_rules WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY currency_code ASC",
                vec![shop_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_curr_rule_row(r)?);
        }
        Ok(out)
    }

    /// Queries 30-day EU Omnibus lowest 1P price (`seller_id IS NULL`) per `PriceSetId`.
    pub async fn fetch_prior_30d_lowest_map(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        price_set_ids: &[PriceSetId],
        currency: CurrencyCode,
        now_ms: i64,
    ) -> Result<HashMap<PriceSetId, i64>, EngineError> {
        let unique = dedup_typed_ids(price_set_ids);
        let since_ms = now_ms.saturating_sub(OMNIBUS_30D_MS);
        let mut out = HashMap::new();
        for chunk in unique.chunks(D1_IN_CHUNK) {
            let mut sql = String::from(
                "SELECT price_set_id, MIN(amount_minor) AS min_amount
                 FROM price_histories
                 WHERE shop_id = ? AND currency_code = ? AND seller_id IS NULL AND recorded_at_ms >= ?",
            );
            let mut params: Vec<SqlValue> = vec![
                shop_id.into(),
                currency.as_str().into(),
                since_ms.into(),
            ];
            append_in_clause(&mut sql, "price_set_id", chunk, &mut params);
            sql.push_str(" GROUP BY price_set_id");
            for r in &store.query_all(&sql, params).await?.rows {
                let ps_id: PriceSetId = row_typed_id(r, "price_set_id")?;
                if let Ok(min_amt) = row_i64(r, "min_amount") {
                    out.insert(ps_id, min_amt);
                }
            }
        }
        Ok(out)
    }

    pub async fn fetch_price_history(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        price_set_id: &PriceSetId,
        limit: i64,
    ) -> Result<Vec<PriceHistoryEntryDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT id, shop_id, price_set_id, variant_id, currency_code, amount_minor, compare_at_minor, seller_id, reason, recorded_at_ms
                 FROM price_histories WHERE shop_id = ? AND price_set_id = ? ORDER BY recorded_at_ms DESC LIMIT ?",
                vec![shop_id.into(), price_set_id.into(), limit.clamp(1, 200).into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_price_history_row(r)?);
        }
        Ok(out)
    }
}
