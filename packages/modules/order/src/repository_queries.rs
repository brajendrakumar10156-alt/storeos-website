//! D1/SQLite query helpers (`hydrate_order_group`, paginated `list_orders`) (`storeos-order`).

use crate::decoders::{decode_order_group_row, decode_order_row};
use crate::inputs::OrderListFilter;
use crate::models::{HydratedOrderGroupDto, OrderRecordDto};
use crate::repository::{OrderRepository, ORDER_COLS};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, OrderGroupId, OrderId, PaginatedResponse, ShopId};
use storeos_mod_common::{escape_like_query, normalize_limit_offset, row_i64, row_typed_id};

impl OrderRepository {
    pub async fn hydrate_order_group(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        group_id: &OrderGroupId,
    ) -> Result<Option<HydratedOrderGroupDto>, EngineError> {
        let grow = store
            .query_one_opt(
                "SELECT id, shop_id, display_id, customer_id, company_id, cart_id, currency_code, status, metadata_json, version, created_at_ms, updated_at_ms
                 FROM order_groups WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), group_id.into()],
            )
            .await?;
        let Some(gr) = grow else {
            return Ok(None);
        };
        let group = decode_order_group_row(&gr)?;
        let child_rows = store
            .query_all(
                "SELECT id FROM orders WHERE shop_id = ? AND order_group_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC",
                vec![shop_id.into(), group_id.into()],
            )
            .await?;
        let mut orders = Vec::with_capacity(child_rows.rows.len());
        let mut total_minor: i64 = 0;
        for cr in &child_rows.rows {
            let oid: OrderId = row_typed_id(cr, "id")?;
            if let Some(h) = Self::hydrate_order(store, shop_id, &oid).await? {
                total_minor = total_minor
                    .checked_add(h.summary.current_order_total_minor)
                    .ok_or(EngineError::MathOverflow)?;
                orders.push(h);
            }
        }
        Ok(Some(HydratedOrderGroupDto {
            group,
            orders,
            total_minor,
        }))
    }

    pub async fn list_orders(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &OrderListFilter,
    ) -> Result<PaginatedResponse<OrderRecordDto>, EngineError> {
        let take = filter.page_size;
        let skip = u64::from(filter.page.unwrap_or(1).saturating_sub(1))
            .saturating_mul(u64::from(take.unwrap_or(50)));
        let (page, limit, offset) = normalize_limit_offset(take, skip, 50)?;
        let mut where_sql = String::from("WHERE shop_id = ? AND deleted_at_ms IS NULL");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        if let Some(cid) = &filter.customer_id {
            where_sql.push_str(" AND customer_id = ?");
            params.push(cid.into());
        }
        if let Some(sid) = &filter.seller_id {
            where_sql.push_str(" AND seller_id = ?");
            params.push(sid.into());
        }
        if let Some(gid) = &filter.order_group_id {
            where_sql.push_str(" AND order_group_id = ?");
            params.push(gid.into());
        }
        if let Some(scid) = &filter.sales_channel_id {
            where_sql.push_str(" AND sales_channel_id = ?");
            params.push(scid.into());
        }
        if let Some(st) = filter.status {
            where_sql.push_str(" AND status = ?");
            params.push(st.to_string().into());
        }
        if let Some(pst) = filter.payment_status {
            where_sql.push_str(" AND payment_status = ?");
            params.push(pst.to_string().into());
        }
        if let Some(fst) = filter.fulfillment_status {
            where_sql.push_str(" AND fulfillment_status = ?");
            params.push(fst.to_string().into());
        }
        if let Some(d) = filter.is_draft {
            where_sql.push_str(" AND is_draft = ?");
            params.push(d.into());
        }
        if let Some(inv) = &filter.invoice_id {
            where_sql.push_str(" AND invoice_id = ?");
            params.push(inv.into());
        }
        if let Some(q) = filter.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let esc = format!("%{}%", escape_like_query(q));
            where_sql.push_str(
                " AND (display_id LIKE ? ESCAPE '\\' OR email LIKE ? ESCAPE '\\' OR po_number LIKE ? ESCAPE '\\')",
            );
            params.push(esc.clone().into());
            params.push(esc.clone().into());
            params.push(esc.into());
        }

        let count_sql = format!("SELECT COUNT(1) AS cnt FROM orders {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let total = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "cnt").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let list_sql = format!(
            "SELECT {ORDER_COLS} FROM orders {where_sql} ORDER BY created_at_ms DESC, id DESC LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?;
        let mut items = Vec::with_capacity(rows.rows.len());
        for row in &rows.rows {
            items.push(decode_order_row(row)?);
        }
        Ok(PaginatedResponse {
            items,
            count: total,
            offset: skip,
            limit: page.get(),
            next_cursor: None,
        })
    }
}
