//! Filtered, paginated D1 query builders for items, reservations, FEFO lots, movements & suppliers.

use crate::decoders::{
    can_view_supplier_costs, decode_item_row, decode_lot_row, decode_movement_row,
    decode_reservation_row, decode_supplier_row, ITEM_SELECT_COLS, LOT_SELECT_COLS,
    MOVEMENT_SELECT_COLS, RESERVATION_SELECT_COLS, SUPPLIER_SELECT_COLS,
};
use crate::inputs::{InventoryItemFilter, ReservationFilter, StockMovementFilter};
use crate::models::{
    DropshipSupplierDto, InventoryItemDto, InventoryLotDto, ReservationItemDto, StockMovementDto,
};
use crate::repository::{InventoryRepository, FILTER_CHUNK_LIMIT};
use crate::validators::{escape_like_query, normalize_sku, validate_country_iso2_opt};
use storeos_kernel::db::{SqlStore, SqlValue, MAX_D1_SQL_PARAMS};
use storeos_kernel::types::{
    EngineError, InventoryItemId, LocationId, RequestContext, ReservationId, ShopId,
};
use storeos_mod_common::{dedup_typed_ids, row_i64};

pub struct InventoryQueries;

impl InventoryQueries {
    pub async fn list_and_count_items(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &InventoryItemFilter,
    ) -> Result<(Vec<InventoryItemDto>, u64), EngineError> {
        let limit = i64::from(filter.page.limit.get());
        let offset = i64::try_from(filter.page.offset).map_err(|_| EngineError::MathOverflow)?;
        let (where_sql, params) = build_item_where(&ctx.shop_id, filter)?;
        let count_row = store
            .query_one_opt(
                &format!("SELECT COUNT(*) AS total FROM inventory_items WHERE {where_sql}"),
                params.clone(),
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) returned zero rows".to_string()))?;
        let total =
            u64::try_from(row_i64(&count_row, "total")?).map_err(|_| EngineError::MathOverflow)?;

        let mut list_params = params;
        list_params.push(limit.into());
        list_params.push(offset.into());
        let list_sql = format!(
            "SELECT {ITEM_SELECT_COLS} FROM inventory_items WHERE {where_sql} ORDER BY created_at_ms DESC, id ASC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&list_sql, list_params).await?;
        let mut items = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            items.push(decode_item_row(row, ctx)?);
        }
        if filter.include_levels && !items.is_empty() {
            InventoryRepository::attach_levels(
                store,
                &ctx.shop_id,
                &mut items,
                filter.with_deleted,
            )
            .await?;
        }
        Ok((items, total))
    }

    pub async fn find_reservation_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ReservationId,
    ) -> Result<Option<ReservationItemDto>, EngineError> {
        let sql = format!(
            "SELECT {RESERVATION_SELECT_COLS} FROM reservation_items WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL"
        );
        let Some(row) = store
            .query_one_opt(&sql, vec![shop_id.into(), id.into()])
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(decode_reservation_row(&row)?))
    }

    pub async fn list_and_count_reservations(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &ReservationFilter,
        now_ms: i64,
    ) -> Result<(Vec<ReservationItemDto>, u64), EngineError> {
        let limit = i64::from(filter.page.limit.get());
        let offset = i64::try_from(filter.page.offset).map_err(|_| EngineError::MathOverflow)?;
        let (where_sql, params) = build_reservation_where(shop_id, filter, now_ms)?;
        let count_row = store
            .query_one_opt(
                &format!("SELECT COUNT(*) AS total FROM reservation_items WHERE {where_sql}"),
                params.clone(),
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) returned zero rows".to_string()))?;
        let total =
            u64::try_from(row_i64(&count_row, "total")?).map_err(|_| EngineError::MathOverflow)?;

        let mut list_params = params;
        list_params.push(limit.into());
        list_params.push(offset.into());
        let list_sql = format!(
            "SELECT {RESERVATION_SELECT_COLS} FROM reservation_items WHERE {where_sql} ORDER BY created_at_ms DESC, id ASC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&list_sql, list_params).await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(decode_reservation_row(row)?);
        }
        Ok((out, total))
    }

    pub async fn list_lots(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_id: Option<&LocationId>,
        now_ms: i64,
        include_expired: bool,
    ) -> Result<Vec<InventoryLotDto>, EngineError> {
        let show_cost = can_view_supplier_costs(ctx);
        let mut sql = format!(
            "SELECT {LOT_SELECT_COLS} FROM inventory_lots WHERE shop_id = ? AND inventory_item_id = ? AND deleted_at_ms IS NULL"
        );
        let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into(), item_id.into()];
        if let Some(lid) = location_id {
            sql.push_str(" AND location_id = ?");
            params.push(lid.into());
        }
        if !include_expired {
            sql.push_str(" AND is_quarantined = 0 AND qty_available > 0 AND (expires_at_ms IS NULL OR expires_at_ms > ?)");
            params.push(now_ms.into());
        }
        sql.push_str(
            " ORDER BY COALESCE(expires_at_ms, 9223372036854775807) ASC, created_at_ms ASC, id ASC",
        );
        let res = store.query_all(&sql, params).await?;
        res.rows
            .iter()
            .map(|r| decode_lot_row(r, show_cost))
            .collect()
    }

    pub async fn list_stock_movements(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &StockMovementFilter,
    ) -> Result<Vec<StockMovementDto>, EngineError> {
        let limit = i64::from(filter.page.limit.get());
        let offset = i64::try_from(filter.page.offset).map_err(|_| EngineError::MathOverflow)?;
        let mut clauses = vec!["shop_id = ?".to_string()];
        let mut params: Vec<SqlValue> = vec![shop_id.into()];
        if let Some(ref iid) = filter.inventory_item_id {
            clauses.push("inventory_item_id = ?".to_string());
            params.push(iid.into());
        }
        if let Some(ref lid) = filter.location_id {
            clauses.push("location_id = ?".to_string());
            params.push(lid.into());
        }
        if let Some(kind) = filter.movement_kind {
            clauses.push("movement_kind = ?".to_string());
            params.push(kind.as_str().into());
        }
        params.push(limit.into());
        params.push(offset.into());
        let sql = format!(
            "SELECT {MOVEMENT_SELECT_COLS} FROM stock_movements WHERE {} ORDER BY created_at_ms DESC, id ASC LIMIT ? OFFSET ?",
            clauses.join(" AND ")
        );
        let res = store.query_all(&sql, params).await?;
        res.rows.iter().map(decode_movement_row).collect()
    }

    pub async fn list_dropship_suppliers(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<DropshipSupplierDto>, EngineError> {
        let sql = format!(
            "SELECT {SUPPLIER_SELECT_COLS} FROM dropship_suppliers WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC"
        );
        let res = store.query_all(&sql, vec![shop_id.into()]).await?;
        res.rows.iter().map(decode_supplier_row).collect()
    }
}

fn build_item_where(
    shop_id: &ShopId,
    filter: &InventoryItemFilter,
) -> Result<(String, Vec<SqlValue>), EngineError> {
    let mut clauses = vec!["shop_id = ?".to_string()];
    let mut params: Vec<SqlValue> = vec![shop_id.into()];
    if !filter.with_deleted {
        clauses.push("deleted_at_ms IS NULL".to_string());
    }
    if let Some(ref q) = filter.q {
        let escaped = escape_like_query(q);
        if !escaped.is_empty() {
            let pat = format!("%{}%", escaped.to_ascii_lowercase());
            clauses.push(
                "(LOWER(sku) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(title, '')) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(barcode, '')) LIKE ? ESCAPE '\\')"
                    .to_string(),
            );
            params.push(pat.clone().into());
            params.push(pat.clone().into());
            params.push(pat.into());
        }
    }
    if let Some(ref ids) = filter.ids {
        let unique: Vec<String> = dedup_typed_ids(ids).into_iter().map(|i| i.to_string()).collect();
        append_in_clause(&mut clauses, &mut params, "id", &unique)?;
    }
    if let Some(ref skus) = filter.skus {
        let mut clean = Vec::with_capacity(skus.len());
        for s in skus {
            clean.push(normalize_sku(s)?);
        }
        append_in_clause(&mut clauses, &mut params, "sku", &clean)?;
    }
    if let Some(ref seller_id) = filter.seller_id {
        clauses.push("seller_id = ?".to_string());
        params.push(seller_id.into());
    }
    if let Some(ref variant_id) = filter.variant_id {
        clauses.push("variant_id = ?".to_string());
        params.push(variant_id.into());
    }
    if let Some(iso) = validate_country_iso2_opt(filter.origin_country.clone())? {
        clauses.push("origin_country = ?".to_string());
        params.push(iso.into());
    }
    if let Some(ref hs) = filter.hs_code {
        clauses.push("hs_code = ?".to_string());
        params.push(hs.trim().into());
    }
    if params.len().saturating_add(2) > MAX_D1_SQL_PARAMS {
        return Err(EngineError::Validation {
            code: "FILTER_TOO_BROAD",
            message: format!("Combined filter params exceed max {MAX_D1_SQL_PARAMS}"),
        });
    }
    Ok((clauses.join(" AND "), params))
}

fn build_reservation_where(
    shop_id: &ShopId,
    filter: &ReservationFilter,
    now_ms: i64,
) -> Result<(String, Vec<SqlValue>), EngineError> {
    let mut clauses = vec!["shop_id = ?".to_string(), "deleted_at_ms IS NULL".to_string()];
    let mut params: Vec<SqlValue> = vec![shop_id.into()];
    if let Some(ref ids) = filter.ids {
        let unique: Vec<String> = dedup_typed_ids(ids).into_iter().map(|i| i.to_string()).collect();
        append_in_clause(&mut clauses, &mut params, "id", &unique)?;
    }
    if let Some(ref iid) = filter.inventory_item_id {
        clauses.push("inventory_item_id = ?".to_string());
        params.push(iid.into());
    }
    if let Some(ref lid) = filter.location_id {
        clauses.push("location_id = ?".to_string());
        params.push(lid.into());
    }
    if let Some(ref oid) = filter.order_id {
        clauses.push("order_id = ?".to_string());
        params.push(oid.into());
    }
    if let Some(ref cid) = filter.cart_id {
        clauses.push("cart_id = ?".to_string());
        params.push(cid.into());
    }
    if let Some(ref line) = filter.line_item_id {
        clauses.push("line_item_id = ?".to_string());
        params.push(line.trim().into());
    }
    if let Some(st) = filter.status {
        clauses.push("status = ?".to_string());
        params.push(st.as_str().into());
    }
    if !filter.include_expired {
        clauses.push("(status != 'ACTIVE' OR expires_at_ms > ?)".to_string());
        params.push(now_ms.into());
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
    if values.len() > FILTER_CHUNK_LIMIT {
        return Err(EngineError::Validation {
            code: "INVALID_FILTER_COUNT",
            message: format!("Filter '{col}' cannot exceed {FILTER_CHUNK_LIMIT} items"),
        });
    }
    let ph = vec!["?"; values.len()].join(",");
    clauses.push(format!("{col} IN ({ph})"));
    for v in values {
        params.push(v.as_str().into());
    }
    Ok(())
}
