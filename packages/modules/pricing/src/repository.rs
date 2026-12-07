//! D1/SQLite repository core for `PriceSet`, `Price`, and `PriceRule` chunked queries (`<= 70` bind params).

use crate::decoders::{decode_price_row, decode_price_rule_row, decode_price_set_row};
use crate::inputs::PriceSetFilter;
use crate::models::{HydratedPriceSetDto, PriceDto, PriceRuleDto, PriceSetDto};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    EngineError, PaginatedResponse, PriceId, PriceSetId, ShopId, VariantId,
};
use storeos_mod_common::{dedup_typed_ids, normalize_limit_offset, row_i64};

pub const D1_IN_CHUNK: usize = 70;
pub const OMNIBUS_30D_MS: i64 = 30 * 24 * 60 * 60 * 1000;

pub struct PricingRepository;

impl PricingRepository {
    pub async fn find_price_set_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &PriceSetId,
        with_deleted: bool,
    ) -> Result<Option<PriceSetDto>, EngineError> {
        let mut sql = String::from(
            "SELECT id, shop_id, variant_id, title, metadata_json, version, created_at_ms, updated_at_ms
             FROM price_sets WHERE shop_id = ? AND id = ?",
        );
        if !with_deleted {
            sql.push_str(" AND deleted_at_ms IS NULL");
        }
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), id.into()])
            .await?;
        row.as_ref().map(decode_price_set_row).transpose()
    }

    pub async fn find_price_set_by_variant(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        variant_id: &VariantId,
    ) -> Result<Option<PriceSetDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, variant_id, title, metadata_json, version, created_at_ms, updated_at_ms
                 FROM price_sets WHERE shop_id = ? AND variant_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), variant_id.into()],
            )
            .await?;
        row.as_ref().map(decode_price_set_row).transpose()
    }

    pub async fn fetch_price_sets(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &PriceSetFilter,
    ) -> Result<PaginatedResponse<PriceSetDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        let clean_set_ids = dedup_typed_ids(&filter.price_set_ids);
        let clean_var_ids = dedup_typed_ids(&filter.variant_ids);
        if clean_set_ids.len() > D1_IN_CHUNK || clean_var_ids.len() > D1_IN_CHUNK {
            return Err(EngineError::Validation {
                code: "TOO_MANY_FILTER_IDS",
                message: format!("Filter ID list must contain <= {D1_IN_CHUNK} items"),
            });
        }

        let mut where_sql = String::from("WHERE shop_id = ?");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];
        if !filter.with_deleted {
            where_sql.push_str(" AND deleted_at_ms IS NULL");
        }
        if !clean_set_ids.is_empty() {
            append_in_clause(&mut where_sql, "id", &clean_set_ids, &mut params);
        }
        if !clean_var_ids.is_empty() {
            append_in_clause(&mut where_sql, "variant_id", &clean_var_ids, &mut params);
        }

        let count_sql = format!("SELECT COUNT(*) AS cnt FROM price_sets {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let count = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "cnt").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let list_sql = format!(
            "SELECT id, shop_id, variant_id, title, metadata_json, version, created_at_ms, updated_at_ms
             FROM price_sets {where_sql} ORDER BY created_at_ms DESC, id ASC LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?.rows;
        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            items.push(decode_price_set_row(row)?);
        }
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn fetch_price_sets_by_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        ids: &[PriceSetId],
    ) -> Result<Vec<PriceSetDto>, EngineError> {
        let unique = dedup_typed_ids(ids);
        let mut out = Vec::new();
        for chunk in unique.chunks(D1_IN_CHUNK) {
            let mut sql = String::from(
                "SELECT id, shop_id, variant_id, title, metadata_json, version, created_at_ms, updated_at_ms
                 FROM price_sets WHERE shop_id = ? AND deleted_at_ms IS NULL",
            );
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            append_in_clause(&mut sql, "id", chunk, &mut params);
            let rows = store.query_all(&sql, params).await?.rows;
            for r in &rows {
                out.push(decode_price_set_row(r)?);
            }
        }
        Ok(out)
    }

    pub async fn hydrate_price_sets(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sets: Vec<PriceSetDto>,
        include_deleted_prices: bool,
    ) -> Result<Vec<HydratedPriceSetDto>, EngineError> {
        if sets.is_empty() {
            return Ok(Vec::new());
        }
        let set_ids: Vec<PriceSetId> = sets.iter().map(|s| s.id.clone()).collect();
        let prices =
            Self::fetch_prices_for_sets(store, shop_id, &set_ids, include_deleted_prices).await?;
        let mut grouped: HashMap<String, Vec<PriceDto>> = HashMap::new();
        for p in prices {
            grouped
                .entry(p.price_set_id.as_str().to_string())
                .or_default()
                .push(p);
        }
        let mut hydrated = Vec::with_capacity(sets.len());
        for set in sets {
            let set_prices = grouped.remove(set.id.as_str()).unwrap_or_default();
            hydrated.push(HydratedPriceSetDto {
                price_set: set,
                prices: set_prices,
            });
        }
        Ok(hydrated)
    }

    pub async fn fetch_prices_for_sets(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        set_ids: &[PriceSetId],
        include_deleted: bool,
    ) -> Result<Vec<PriceDto>, EngineError> {
        let unique = dedup_typed_ids(set_ids);
        let mut all_prices = Vec::new();
        for chunk in unique.chunks(D1_IN_CHUNK) {
            let mut sql = String::from(
                "SELECT id, shop_id, price_set_id, price_list_id, title, currency_code, amount_minor, raw_amount_str,
                        compare_at_minor, cost_minor, min_margin_minor, max_margin_minor, max_discount_bps,
                        formula_mode, formula_bps, formula_round_multiple, formula_surcharge_minor,
                        min_quantity, max_quantity, seller_id, rules_count, version, updated_at_ms
                 FROM prices WHERE shop_id = ?",
            );
            if !include_deleted {
                sql.push_str(" AND deleted_at_ms IS NULL");
            }
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            append_in_clause(&mut sql, "price_set_id", chunk, &mut params);
            sql.push_str(" ORDER BY min_quantity ASC, amount_minor ASC, id ASC");
            let rows = store.query_all(&sql, params).await?.rows;
            for r in &rows {
                all_prices.push(decode_price_row(r)?);
            }
        }
        if all_prices.is_empty() {
            return Ok(all_prices);
        }

        let price_ids: Vec<PriceId> = all_prices.iter().map(|p| p.id.clone()).collect();
        let mut rules_by_price = Self::fetch_rules_for_prices(store, shop_id, &price_ids).await?;
        for price in &mut all_prices {
            price.rules = rules_by_price.remove(price.id.as_str()).unwrap_or_default();
        }
        Ok(all_prices)
    }

    pub async fn fetch_rules_for_prices(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        price_ids: &[PriceId],
    ) -> Result<HashMap<String, Vec<PriceRuleDto>>, EngineError> {
        let unique = dedup_typed_ids(price_ids);
        let mut out: HashMap<String, Vec<PriceRuleDto>> = HashMap::new();
        for chunk in unique.chunks(D1_IN_CHUNK) {
            let mut sql = String::from(
                "SELECT id, shop_id, price_id, attribute, value, operator, priority, updated_at_ms
                 FROM price_rules WHERE shop_id = ? AND deleted_at_ms IS NULL",
            );
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            append_in_clause(&mut sql, "price_id", chunk, &mut params);
            let rows = store.query_all(&sql, params).await?.rows;
            for r in &rows {
                let rule = decode_price_rule_row(r)?;
                out.entry(rule.price_id.as_str().to_string())
                    .or_default()
                    .push(rule);
            }
        }
        Ok(out)
    }
}

pub fn append_in_clause<Tag>(
    sql: &mut String,
    col: &str,
    ids: &[storeos_kernel::types::TypedId<Tag>],
    params: &mut Vec<SqlValue>,
) {
    sql.push_str(&format!(" AND {col} IN ("));
    for (idx, id) in ids.iter().enumerate() {
        if idx > 0 {
            sql.push(',');
        }
        sql.push('?');
        params.push(id.as_str().into());
    }
    sql.push(')');
}

pub fn opt_text_sql(v: Option<&str>) -> SqlValue {
    match v {
        Some(s) => SqlValue::Text(s.to_string()),
        None => SqlValue::Null,
    }
}

pub fn opt_i64_sql(v: Option<i64>) -> SqlValue {
    match v {
        Some(n) => SqlValue::Int(n),
        None => SqlValue::Null,
    }
}

pub fn opt_id_sql<Tag>(v: Option<&storeos_kernel::types::TypedId<Tag>>) -> SqlValue {
    match v {
        Some(id) => SqlValue::Text(id.as_str().to_string()),
        None => SqlValue::Null,
    }
}

pub fn merge_statements_under_d1_cap(stmts: Vec<SqlStmt>) -> Result<Vec<SqlStmt>, EngineError> {
    if stmts.len() > 95 {
        return Err(EngineError::Validation {
            code: "D1_ATOMIC_BATCH_LIMIT_EXCEEDED",
            message: format!(
                "Atomic mutation batch generated {} statements; keep <= 95 per D1 transaction",
                stmts.len()
            ),
        });
    }
    Ok(stmts)
}
