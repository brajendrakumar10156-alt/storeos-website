//! Safe parameterized filter builder and chunked D1 lookups for `storeos-stock-location`.

use crate::decoders::{
    decode_address_row, decode_location_row, decode_service_zone_row, ADDR_SELECT_COLS,
    LOC_SELECT_COLS, ZONE_SELECT_COLS,
};
use crate::models::{
    StockLocationAddressDto, StockLocationDto, StockLocationFilter, StockLocationServiceZoneDto,
};
use crate::validators::{escape_like_query, validate_country_iso2};
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue, MAX_D1_SQL_PARAMS};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, LocationId, RequestContext, ShopId, StockLocationAddressId, UlidId,
};
use storeos_mod_common::{commit_with_outbox, dedup_typed_ids, row_i64, row_str, OutboxMutation};

pub const MAX_FILTER_ID_LIST: usize = 70;
const LINK_QUERY_CHUNK: usize = 70;

pub struct StockLocationRepository;

impl StockLocationRepository {
    pub async fn find_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &LocationId,
        with_deleted: bool,
        include_address: bool,
    ) -> Result<Option<StockLocationDto>, EngineError> {
        let deleted_clause = if with_deleted { "" } else { " AND sl.deleted_at_ms IS NULL" };
        let sql = format!(
            "SELECT {LOC_SELECT_COLS} FROM stock_locations sl WHERE sl.shop_id = ? AND sl.id = ?{deleted_clause}"
        );
        let Some(row) = store.query_one_opt(&sql, vec![shop_id.into(), id.into()]).await? else {
            return Ok(None);
        };
        let mut dto = decode_location_row(&row)?;
        Self::attach_relations(
            store,
            shop_id,
            std::slice::from_mut(&mut dto),
            include_address,
            with_deleted,
        )
        .await?;
        Ok(Some(dto))
    }

    pub async fn find_address_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        address_id: &StockLocationAddressId,
        with_deleted: bool,
    ) -> Result<Option<StockLocationAddressDto>, EngineError> {
        let deleted_clause = if with_deleted { "" } else { " AND deleted_at_ms IS NULL" };
        let sql = format!(
            "SELECT {ADDR_SELECT_COLS} FROM stock_location_addresses WHERE shop_id = ? AND id = ?{deleted_clause}"
        );
        let Some(row) = store
            .query_one_opt(&sql, vec![shop_id.into(), address_id.into()])
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(decode_address_row(&row)?))
    }

    pub async fn find_active_name_conflicts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        lower_names: &[String],
        excluded_ids: &HashSet<String>,
    ) -> Result<Vec<String>, EngineError> {
        if lower_names.is_empty() {
            return Ok(Vec::new());
        }
        let mut conflicts = Vec::new();
        for chunk in lower_names.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id, name FROM stock_locations WHERE shop_id = ? AND deleted_at_ms IS NULL AND LOWER(name) IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for name in chunk {
                params.push(name.as_str().into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let id = row_str(row, "id")?;
                if !excluded_ids.contains(&id) {
                    conflicts.push(row_str(row, "name")?);
                }
            }
        }
        Ok(conflicts)
    }

    pub async fn find_address_binding_conflicts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        address_ids: &[StockLocationAddressId],
        excluded_loc_ids: &HashSet<String>,
    ) -> Result<Vec<(String, String)>, EngineError> {
        let unique = dedup_typed_ids(address_ids);
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let mut conflicts = Vec::new();
        for chunk in unique.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id, address_id FROM stock_locations WHERE shop_id = ? AND deleted_at_ms IS NULL AND address_id IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for aid in chunk {
                params.push(aid.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let loc_id = row_str(row, "id")?;
                let addr_id = row_str(row, "address_id")?;
                if !excluded_loc_ids.contains(&loc_id) {
                    conflicts.push((loc_id, addr_id));
                }
            }
        }
        Ok(conflicts)
    }

    pub async fn list_addresses_map(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        address_ids: &[StockLocationAddressId],
        with_deleted: bool,
    ) -> Result<HashMap<String, StockLocationAddressDto>, EngineError> {
        let unique = dedup_typed_ids(address_ids);
        let mut out = HashMap::with_capacity(unique.len());
        if unique.is_empty() {
            return Ok(out);
        }
        let deleted_clause = if with_deleted { "" } else { " AND deleted_at_ms IS NULL" };
        for chunk in unique.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT {ADDR_SELECT_COLS} FROM stock_location_addresses WHERE shop_id = ?{deleted_clause} AND id IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for aid in chunk {
                params.push(aid.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let dto = decode_address_row(row)?;
                out.insert(dto.id.to_string(), dto);
            }
        }
        Ok(out)
    }

    pub async fn list_fulfillment_set_map(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        loc_ids: &[LocationId],
    ) -> Result<HashMap<String, Vec<UlidId>>, EngineError> {
        let unique = dedup_typed_ids(loc_ids);
        let mut out: HashMap<String, Vec<UlidId>> = HashMap::with_capacity(unique.len());
        if unique.is_empty() {
            return Ok(out);
        }
        for chunk in unique.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT stock_location_id, fulfillment_set_id FROM stock_location_fulfillment_sets WHERE shop_id = ? AND deleted_at_ms IS NULL AND stock_location_id IN ({placeholders}) ORDER BY created_at_ms ASC, fulfillment_set_id ASC"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let loc_id = row_str(row, "stock_location_id")?;
                let fs_id = UlidId::parse(&row_str(row, "fulfillment_set_id")?)?;
                out.entry(loc_id).or_default().push(fs_id);
            }
        }
        Ok(out)
    }

    pub async fn attach_relations(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        locs: &mut [StockLocationDto],
        include_address: bool,
        with_deleted: bool,
    ) -> Result<(), EngineError> {
        if locs.is_empty() {
            return Ok(());
        }
        let loc_ids: Vec<LocationId> = locs.iter().map(|l| l.id.clone()).collect();
        let mut fsets = Self::list_fulfillment_set_map(store, shop_id, &loc_ids).await?;
        let addrs = if include_address {
            let addr_ids: Vec<StockLocationAddressId> =
                locs.iter().filter_map(|l| l.address_id.clone()).collect();
            Self::list_addresses_map(store, shop_id, &addr_ids, with_deleted).await?
        } else {
            HashMap::new()
        };
        for loc in locs {
            loc.fulfillment_set_ids = fsets.remove(loc.id.as_str()).unwrap_or_default();
            if include_address && let Some(ref aid) = loc.address_id {
                loc.address = addrs.get(aid.as_str()).cloned();
            }
        }
        Ok(())
    }

    pub async fn list_and_count_locations(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &StockLocationFilter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<StockLocationDto>, u64), EngineError> {
        let (where_sql, params) = build_location_where(shop_id, filter)?;
        let count_sql = format!("SELECT COUNT(*) AS total FROM stock_locations sl WHERE {where_sql}");
        let count_row = store
            .query_one_opt(&count_sql, params.clone())
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) query returned zero rows".to_string()))?;
        let total =
            u64::try_from(row_i64(&count_row, "total")?).map_err(|_| EngineError::MathOverflow)?;

        let mut list_params = params;
        list_params.push(limit.into());
        list_params.push(offset.into());
        let list_sql = format!(
            "SELECT {LOC_SELECT_COLS} FROM stock_locations sl WHERE {where_sql} ORDER BY sl.is_default DESC, sl.priority_rank ASC, sl.created_at_ms ASC, sl.id ASC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&list_sql, list_params).await?;
        let mut items = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            items.push(decode_location_row(row)?);
        }
        Self::attach_relations(store, shop_id, &mut items, filter.include_address, filter.with_deleted)
            .await?;
        Ok((items, total))
    }

    pub async fn list_service_zones_for_locations(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        loc_ids: &[LocationId],
        country_code: Option<&str>,
        active_only: bool,
    ) -> Result<Vec<StockLocationServiceZoneDto>, EngineError> {
        let unique = dedup_typed_ids(loc_ids);
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let mut zones = Vec::new();
        for chunk in unique.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut sql = format!(
                "SELECT {ZONE_SELECT_COLS} FROM stock_location_service_zones WHERE shop_id = ? AND deleted_at_ms IS NULL AND stock_location_id IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 2);
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            if active_only {
                sql.push_str(" AND is_active = 1");
            }
            if let Some(country) = country_code {
                sql.push_str(" AND UPPER(country_code) = ?");
                params.push(country.into());
            }
            sql.push_str(" ORDER BY zone_priority ASC, LENGTH(postal_prefix) DESC, id ASC");
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                zones.push(decode_service_zone_row(row)?);
            }
        }
        Ok(zones)
    }

    pub async fn table_exists(store: &dyn SqlStore, table_name: &str) -> Result<bool, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?",
                vec![table_name.into()],
            )
            .await?;
        Ok(row.is_some())
    }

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

fn build_location_where(
    shop_id: &ShopId,
    filter: &StockLocationFilter,
) -> Result<(String, Vec<SqlValue>), EngineError> {
    let mut clauses = vec!["sl.shop_id = ?".to_string()];
    let mut params: Vec<SqlValue> = vec![shop_id.into()];
    if !filter.with_deleted {
        clauses.push("sl.deleted_at_ms IS NULL".to_string());
    }
    if let Some(ref raw_q) = filter.q {
        let escaped = escape_like_query(raw_q);
        if !escaped.is_empty() {
            let pattern = format!("%{}%", escaped.to_ascii_lowercase());
            clauses.push(
                "(LOWER(sl.name) LIKE ? ESCAPE '\\' OR EXISTS (SELECT 1 FROM stock_location_addresses a WHERE a.id = sl.address_id AND a.shop_id = sl.shop_id AND a.deleted_at_ms IS NULL AND (LOWER(COALESCE(a.city, '')) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(a.postal_code, '')) LIKE ? ESCAPE '\\')))"
                    .to_string(),
            );
            params.push(pattern.clone().into());
            params.push(pattern.clone().into());
            params.push(pattern.into());
        }
    }
    if !filter.ids.is_empty() {
        let strs: Vec<String> = dedup_typed_ids(&filter.ids).into_iter().map(|i| i.to_string()).collect();
        append_in_clause(&mut clauses, &mut params, "sl.id", &strs)?;
    }
    if !filter.names.is_empty() {
        let clean: Vec<String> = filter
            .names
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        append_in_clause(&mut clauses, &mut params, "LOWER(sl.name)", &clean)?;
    }
    if let Some(ref country) = filter.country_code {
        let iso = validate_country_iso2(country)?;
        clauses.push(
            "EXISTS (SELECT 1 FROM stock_location_addresses a WHERE a.id = sl.address_id AND a.shop_id = sl.shop_id AND a.deleted_at_ms IS NULL AND UPPER(a.country_code) = ?)"
                .to_string(),
        );
        params.push(iso.into());
    }
    if let Some(kind) = filter.location_kind {
        clauses.push("sl.location_kind = ?".to_string());
        params.push(kind.as_str().into());
    }
    if let Some(cc) = filter.click_and_collect {
        clauses.push("sl.click_and_collect = ?".to_string());
        params.push(cc.as_str().into());
    }
    if let Some(is_priv) = filter.is_private {
        clauses.push("sl.is_private = ?".to_string());
        params.push(is_priv.into());
    }
    if let Some(is_def) = filter.is_default {
        clauses.push("sl.is_default = ?".to_string());
        params.push(is_def.into());
    }
    if let Some(ref sc_id) = filter.sales_channel_id {
        clauses.push(
            "EXISTS (SELECT 1 FROM sales_channel_stock_locations scsl WHERE scsl.shop_id = sl.shop_id AND scsl.stock_location_id = sl.id AND scsl.sales_channel_id = ? AND scsl.deleted_at_ms IS NULL)"
                .to_string(),
        );
        params.push(sc_id.into());
    }
    if params.len().saturating_add(2) > MAX_D1_SQL_PARAMS {
        return Err(EngineError::Validation {
            code: "FILTER_TOO_BROAD",
            message: format!("Too many combined filter parameters (max {MAX_D1_SQL_PARAMS})"),
        });
    }
    Ok((clauses.join(" AND "), params))
}

fn append_in_clause(
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
    col: &str,
    values: &[String],
) -> Result<(), EngineError> {
    if values.is_empty() {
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
        params.push(v.as_str().into());
    }
    Ok(())
}
