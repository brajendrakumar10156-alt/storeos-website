//! SQL link-loader, name-conflict check, domain-channel delete guard & filter helpers
//! split from `repository.rs` to keep every file `<= 450` lines.

use crate::models::{SalesChannelDto, SalesChannelFilter};
use crate::validators::{dedup_typed_ids, MAX_FILTER_ID_LIST};
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    ApiKeyId, EngineError, LocationId, ProductId, RequestContext, SalesChannelId, ShopId,
};
use storeos_mod_common::{
    commit_with_outbox, row_opt_typed_id, row_str, row_typed_id, table_exists, OutboxMutation,
};

pub(crate) const LINK_QUERY_CHUNK: usize = 70;

impl crate::repository::SalesChannelRepository {
    /// Returns any IDs from `candidate_ids` bound to active `store_domains` rows.
    pub async fn find_domain_channels_in_use(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        candidate_ids: &[SalesChannelId],
    ) -> Result<Vec<SalesChannelId>, EngineError> {
        let deduped = dedup_typed_ids(candidate_ids);
        if deduped.is_empty() || !table_exists(store, "store_domains").await? {
            return Ok(Vec::new());
        }
        let mut in_use = Vec::new();
        for chunk in deduped.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT DISTINCT sales_channel_id FROM store_domains
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND sales_channel_id IN ({placeholders})"
            );
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                if let Some(sc_id) = row_opt_typed_id(row, "sales_channel_id")? {
                    in_use.push(sc_id);
                }
            }
        }
        Ok(in_use)
    }

    /// Checks whether active channel names collide with other active channels in `shop_id`.
    pub async fn find_active_name_conflicts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        names_lower: &[String],
        exclude_ids: &HashSet<String>,
    ) -> Result<Vec<String>, EngineError> {
        if names_lower.is_empty() {
            return Ok(Vec::new());
        }
        let mut conflicts = Vec::new();
        for chunk in names_lower.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id, name FROM sales_channels
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND LOWER(name) IN ({placeholders})"
            );
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push(shop_id.into());
            for n in chunk {
                params.push(n.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let id = row_str(row, "id")?;
                if !exclude_ids.contains(&id) {
                    conflicts.push(row_str(row, "name")?);
                }
            }
        }
        Ok(conflicts)
    }

    pub async fn attach_links(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        channels: &mut [SalesChannelDto],
    ) -> Result<(), EngineError> {
        let sc_ids: Vec<SalesChannelId> = channels.iter().map(|c| c.id.clone()).collect();
        let mut loc_map: HashMap<String, Vec<LocationId>> = HashMap::new();
        let mut prod_map: HashMap<String, Vec<ProductId>> = HashMap::new();
        let mut key_map: HashMap<String, Vec<ApiKeyId>> = HashMap::new();

        for chunk in sc_ids.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }

            let loc_sql = format!(
                "SELECT sales_channel_id, stock_location_id FROM sales_channel_stock_locations
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND sales_channel_id IN ({placeholders})
                 ORDER BY created_at_ms ASC"
            );
            for row in &store.query_all(&loc_sql, params.clone()).await?.rows {
                let sc = row_str(row, "sales_channel_id")?;
                let lid: LocationId = row_typed_id(row, "stock_location_id")?;
                loc_map.entry(sc).or_default().push(lid);
            }

            let prod_sql = format!(
                "SELECT sales_channel_id, product_id FROM product_sales_channels
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND sales_channel_id IN ({placeholders})
                 ORDER BY created_at_ms ASC"
            );
            for row in &store.query_all(&prod_sql, params.clone()).await?.rows {
                let sc = row_str(row, "sales_channel_id")?;
                let pid: ProductId = row_typed_id(row, "product_id")?;
                prod_map.entry(sc).or_default().push(pid);
            }

            let key_sql = format!(
                "SELECT sales_channel_id, api_key_id FROM api_key_sales_channels
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND sales_channel_id IN ({placeholders})
                 ORDER BY created_at_ms ASC"
            );
            for row in &store.query_all(&key_sql, params).await?.rows {
                let sc = row_str(row, "sales_channel_id")?;
                let kid: ApiKeyId = row_typed_id(row, "api_key_id")?;
                key_map.entry(sc).or_default().push(kid);
            }
        }

        for ch in channels {
            let key = ch.id.to_string();
            if let Some(locs) = loc_map.remove(&key) {
                ch.location_ids = locs;
            }
            if let Some(prods) = prod_map.remove(&key) {
                ch.product_ids = prods;
            }
            if let Some(keys) = key_map.remove(&key) {
                ch.api_key_ids = keys;
            }
        }
        Ok(())
    }

    /// Commits chunked SQL batches under Cloudflare D1 bounds and emits outbox event on final batch.
    pub async fn commit_chunked_batches(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        stmts: Vec<SqlStmt>,
        chunk_size: usize,
        mutation: OutboxMutation,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        if stmts.is_empty() {
            return Ok(());
        }
        let safe_chunk = chunk_size.clamp(1, 50);
        let total_chunks = stmts.len().div_ceil(safe_chunk);
        for (idx, chunk) in stmts.chunks(safe_chunk).enumerate() {
            if idx + 1 == total_chunks {
                commit_with_outbox(store, sink, ctx, chunk.to_vec(), mutation.clone(), now_ms)
                    .await?;
            } else {
                store.exec_batch_atomic(chunk.to_vec()).await?;
            }
        }
        Ok(())
    }
}

pub(crate) fn escape_sql_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn append_in_clause(
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
    col: &str,
    values: &[String],
    allow_empty: bool,
) -> Result<(), EngineError> {
    if values.is_empty() {
        if allow_empty {
            clauses.push("1 = 0".to_string());
        }
        return Ok(());
    }
    if values.len() > MAX_FILTER_ID_LIST {
        return Err(EngineError::Validation {
            code: "INVALID_FILTER_COUNT",
            message: format!("Filter '{col}' cannot exceed {MAX_FILTER_ID_LIST} items"),
        });
    }
    let placeholders = vec!["?"; values.len()].join(",");
    clauses.push(format!("{col} IN ({placeholders})"));
    for v in values {
        params.push(v.into());
    }
    Ok(())
}

pub(crate) fn append_exists_link_filter(
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
    link_table: &str,
    target_col: &str,
    values: &[String],
) -> Result<(), EngineError> {
    if values.len() > MAX_FILTER_ID_LIST {
        return Err(EngineError::Validation {
            code: "INVALID_FILTER_COUNT",
            message: format!("Link filter '{target_col}' cannot exceed {MAX_FILTER_ID_LIST} items"),
        });
    }
    let placeholders = vec!["?"; values.len()].join(",");
    clauses.push(format!(
        "EXISTS (SELECT 1 FROM {link_table} l WHERE l.shop_id = sc.shop_id AND l.sales_channel_id = sc.id AND l.deleted_at_ms IS NULL AND l.{target_col} IN ({placeholders}))"
    ));
    for v in values {
        params.push(v.into());
    }
    Ok(())
}

pub(crate) fn append_range_filter(
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
    col: &str,
    after: Option<i64>,
    before: Option<i64>,
) {
    if let Some(a) = after {
        clauses.push(format!("{col} >= ?"));
        params.push(a.into());
    }
    if let Some(b) = before {
        clauses.push(format!("{col} <= ?"));
        params.push(b.into());
    }
}

pub(crate) fn normalize_filter_names(filter: &SalesChannelFilter) -> Vec<String> {
    filter
        .names
        .iter()
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .collect()
}
