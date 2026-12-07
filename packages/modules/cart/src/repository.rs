//! D1/SQLite repository for `carts`, `cart_addresses`, `cart_line_items`, adjustments,
//! tax lines, `cart_shipping_methods`, `cart_credit_lines`, and OCC atomic outbox commits.

use crate::decoders::{
    decode_cart_address_row, decode_cart_line_row, decode_cart_row, decode_credit_line_row,
    decode_line_adjustment_row, decode_line_tax_line_row, decode_shipping_adjustment_row,
    decode_shipping_method_row, decode_shipping_tax_line_row, opt_str_sql,
};
use crate::decoders_ops::decode_promo_code_row;
use crate::engine_totals_cart::decorate_cart_totals;
use crate::errors::CartModuleError;
use crate::inputs::CartFilter;
use crate::models::{
    AddressKind, CartAddressDto, CartCreditLineDto, CartLineAdjustmentDto, CartLineItemDto,
    CartLineTaxLineDto, CartPromoCodeDto, CartRecordDto, CartShippingAdjustmentDto,
    CartShippingMethodDto, CartShippingTaxLineDto, HydratedCartDto,
};
use std::collections::HashMap;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CartId, CartLineItemId, CartShippingMethodId, EngineError, PaginatedResponse, RequestContext,
    ShopId, UlidId,
};
use storeos_mod_common::{commit_with_outbox, normalize_limit_offset, OutboxMutation};

const CART_COLS: &str = "id, shop_id, store_id, sales_channel_id, region_id, customer_id, company_id, preferred_stock_location_id, session_token_sha256, email, currency_code, locale, shipping_pincode, tax_identifier_kind, tax_identifier_value, tax_exemption_reason, po_number, po_document_ref, customer_note, free_shipping_threshold_minor, applied_promo_codes_json, status, context_hash_sha256, abandoned_winback_stage, completion_claimed_at_ms, completed_at_ms, completed_order_id, completed_order_group_id, last_op_id, version, expires_at_ms, metadata_json, created_at_ms, updated_at_ms";
const ADDR_COLS: &str = "id, shop_id, cart_id, address_kind, customer_address_id, company, first_name, last_name, address_1, address_2, city, country_code, province, postal_code, phone, metadata_json, created_at_ms, updated_at_ms";
const LINE_COLS: &str = "id, shop_id, cart_id, variant_id, product_id, seller_id, shipping_profile_id, parent_line_item_id, line_kind, title, subtitle, thumbnail, product_title, product_handle, product_type, product_collection, variant_sku, variant_barcode, variant_title, variant_option_values_json, hsn_code, quantity, min_purchase, max_purchase, purchase_steps, unit_price_minor, compare_at_unit_price_minor, unit_mrp_minor, requires_shipping, is_discountable, is_giftcard, is_tax_inclusive, is_custom_price, is_custom_or_preorder, on_sale_excluded_from_promo, line_checksum_sha256, sort_order, metadata_json, version, created_at_ms, updated_at_ms";
const LINE_ADJ_COLS: &str = "id, shop_id, cart_id, item_id, seller_id, promotion_id, code, description, amount_minor, is_tax_inclusive, provider_id, metadata_json, created_at_ms, updated_at_ms";
const LINE_TAX_COLS: &str = "id, shop_id, cart_id, item_id, tax_rate_id, code, description, rate_ppm, amount_minor, tax_component, provider_id, data_json, metadata_json, created_at_ms, updated_at_ms";
const SHIP_COLS: &str = "id, shop_id, cart_id, seller_id, shipping_option_id, shipping_profile_id, collection_point_id, external_shipping_method_id, name, description, amount_minor, is_tax_inclusive, data_json, metadata_json, created_at_ms, updated_at_ms";
const SHIP_ADJ_COLS: &str = "id, shop_id, cart_id, shipping_method_id, seller_id, promotion_id, code, description, amount_minor, is_tax_inclusive, provider_id, metadata_json, created_at_ms, updated_at_ms";
const SHIP_TAX_COLS: &str = "id, shop_id, cart_id, shipping_method_id, tax_rate_id, code, description, rate_ppm, amount_minor, tax_component, provider_id, data_json, metadata_json, created_at_ms, updated_at_ms";
const CREDIT_COLS: &str = "id, shop_id, cart_id, kind, reference, reference_id, code_or_label, amount_minor, metadata_json, created_at_ms, updated_at_ms";
const PROMO_COLS: &str = "id, shop_id, cart_id, code, seller_id, is_automatic, created_at_ms";

pub struct CartRepository;

impl CartRepository {
    /// Generates an atomic D1 OCC statement pair (`UPDATE carts ...` + constraint abort guard)
    /// so concurrent writers cleanly abort the entire batch on stale `version`.
    pub fn build_occ_touch_stmts(
        shop_id: &ShopId,
        cart_id: &CartId,
        expected_version: i64,
        op_id: &str,
        now_ms: i64,
    ) -> [SqlStmt; 2] {
        let upd = SqlStmt::new(
            "UPDATE carts SET version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
            vec![
                op_id.into(),
                now_ms.into(),
                shop_id.into(),
                cart_id.into(),
                expected_version.into(),
            ],
        );
        let guard = Self::build_occ_abort_guard(shop_id, cart_id, op_id);
        [upd, guard]
    }

    pub fn build_occ_abort_guard(shop_id: &ShopId, cart_id: &CartId, op_id: &str) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO cart_locks (shop_id, cart_id, owner_token, acquired_at_ms, expires_at_ms)
             SELECT ?, ?, NULL, 0, 0
             WHERE NOT EXISTS (
                 SELECT 1 FROM carts WHERE shop_id = ? AND id = ? AND last_op_id = ? AND deleted_at_ms IS NULL
             )",
            vec![
                shop_id.into(),
                cart_id.into(),
                shop_id.into(),
                cart_id.into(),
                op_id.into(),
            ],
        )
    }

    /// Commits OCC cart mutations + outbox atomically, translating constraint abort to `Conflict`.
    pub async fn commit_occ_batch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        stmts: Vec<SqlStmt>,
        mutation: OutboxMutation,
        cart_id: &CartId,
        now_ms: i64,
    ) -> Result<Vec<SqlQueryResult>, EngineError> {
        let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await;
        match res {
            Ok(rows) => {
                if rows.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
                    return Err(CartModuleError::Conflict {
                        message: format!("Optimistic concurrency conflict mutating cart '{cart_id}'"),
                    }
                    .into());
                }
                Ok(rows)
            }
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("NOT NULL constraint failed")
                    || msg.contains("UNIQUE constraint failed")
                    || msg.contains("cart_locks.owner_token")
                    || msg.contains("Conflict")
                {
                    Err(CartModuleError::Conflict {
                        message: format!("Optimistic concurrency conflict mutating cart '{cart_id}'"),
                    }
                    .into())
                } else {
                    Err(err)
                }
            }
        }
    }

    pub async fn find_cart_record(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Option<CartRecordDto>, EngineError> {
        let sql = format!(
            "SELECT {CART_COLS} FROM carts WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), cart_id.into()])
            .await?;
        row.as_ref().map(decode_cart_row).transpose()
    }

    pub async fn find_cart_by_session_hash(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        session_hash: &str,
    ) -> Result<Option<CartRecordDto>, EngineError> {
        let sql = format!(
            "SELECT {CART_COLS} FROM carts WHERE shop_id = ? AND session_token_sha256 = ? AND deleted_at_ms IS NULL LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), session_hash.into()])
            .await?;
        row.as_ref().map(decode_cart_row).transpose()
    }

    pub async fn hydrate_cart(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Option<HydratedCartDto>, EngineError> {
        let Some(cart) = Self::find_cart_record(store, shop_id, cart_id).await? else {
            return Ok(None);
        };
        let addrs = Self::list_addresses(store, shop_id, cart_id).await?;
        let mut shipping_address = None;
        let mut billing_address = None;
        for a in addrs {
            match a.address_kind {
                AddressKind::Shipping => shipping_address = Some(a),
                AddressKind::Billing => billing_address = Some(a),
            }
        }

        let mut items = Self::list_line_items(store, shop_id, cart_id).await?;
        let line_adjs = Self::list_line_adjustments(store, shop_id, cart_id).await?;
        let line_taxes = Self::list_line_tax_lines(store, shop_id, cart_id).await?;
        let mut adj_by_item: HashMap<String, Vec<CartLineAdjustmentDto>> = HashMap::new();
        for a in line_adjs {
            adj_by_item.entry(a.item_id.as_str().to_string()).or_default().push(a);
        }
        let mut tax_by_item: HashMap<String, Vec<CartLineTaxLineDto>> = HashMap::new();
        for t in line_taxes {
            tax_by_item.entry(t.item_id.as_str().to_string()).or_default().push(t);
        }
        for item in &mut items {
            let key = item.id.as_str();
            if let Some(a) = adj_by_item.remove(key) {
                item.adjustments = a;
            }
            if let Some(t) = tax_by_item.remove(key) {
                item.tax_lines = t;
            }
        }

        let mut shipping_methods = Self::list_shipping_methods(store, shop_id, cart_id).await?;
        let ship_adjs = Self::list_shipping_adjustments(store, shop_id, cart_id).await?;
        let ship_taxes = Self::list_shipping_tax_lines(store, shop_id, cart_id).await?;
        let mut adj_by_sm: HashMap<String, Vec<CartShippingAdjustmentDto>> = HashMap::new();
        for a in ship_adjs {
            adj_by_sm.entry(a.shipping_method_id.as_str().to_string()).or_default().push(a);
        }
        let mut tax_by_sm: HashMap<String, Vec<CartShippingTaxLineDto>> = HashMap::new();
        for t in ship_taxes {
            tax_by_sm.entry(t.shipping_method_id.as_str().to_string()).or_default().push(t);
        }
        for sm in &mut shipping_methods {
            let key = sm.id.as_str();
            if let Some(a) = adj_by_sm.remove(key) {
                sm.adjustments = a;
            }
            if let Some(t) = tax_by_sm.remove(key) {
                sm.tax_lines = t;
            }
        }

        let credit_lines = Self::list_credit_lines(store, shop_id, cart_id).await?;
        let promo_codes = Self::list_promo_codes(store, shop_id, cart_id).await?;

        let mut hydrated = HydratedCartDto {
            cart,
            shipping_address,
            billing_address,
            items,
            shipping_methods,
            credit_lines,
            promo_codes,
            totals: Default::default(),
        };
        decorate_cart_totals(&mut hydrated)?;
        Ok(Some(hydrated))
    }

    pub async fn list_carts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &CartFilter,
    ) -> Result<PaginatedResponse<CartRecordDto>, EngineError> {
        let req_offset = u64::try_from(filter.offset.max(0)).unwrap_or(0);
        let (page_size, limit, offset) =
            normalize_limit_offset(Some(u32::from(filter.limit.get())), req_offset, 20)?;
        let mut clauses = vec!["shop_id = ?".to_string(), "deleted_at_ms IS NULL".to_string()];
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        if let Some(ref cid) = filter.customer_id {
            clauses.push("customer_id = ?".to_string());
            params.push(cid.into());
        }
        if let Some(st) = filter.status {
            clauses.push("status = ?".to_string());
            params.push(st.to_string().into());
        }
        if let Some(ref sc) = filter.sales_channel_id {
            clauses.push("sales_channel_id = ?".to_string());
            params.push(sc.into());
        }
        if let Some(ref sid) = filter.store_id {
            clauses.push("store_id = ?".to_string());
            params.push(sid.into());
        }

        let where_sql = clauses.join(" AND ");
        let count_sql = format!("SELECT COUNT(*) AS cnt FROM carts WHERE {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let count = count_row
            .as_ref()
            .and_then(|r| storeos_mod_common::row_i64(r, "cnt").ok())
            .unwrap_or(0);

        let list_sql = format!(
            "SELECT {CART_COLS} FROM carts WHERE {where_sql} ORDER BY updated_at_ms DESC LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let res = store.query_all(&list_sql, params).await?;
        let mut items = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            items.push(decode_cart_row(row)?);
        }
        Ok(PaginatedResponse {
            items,
            count: u64::try_from(count.max(0)).unwrap_or(0),
            limit: page_size.get(),
            offset: req_offset,
            next_cursor: None,
        })
    }

    pub async fn list_addresses(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartAddressDto>, EngineError> {
        let sql = format!(
            "SELECT {ADDR_COLS} FROM cart_addresses WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 10"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_cart_address_row).collect()
    }

    pub async fn list_line_items(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartLineItemDto>, EngineError> {
        let sql = format!(
            "SELECT {LINE_COLS} FROM cart_line_items WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY sort_order ASC, created_at_ms ASC LIMIT 500"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_cart_line_row).collect()
    }

    pub async fn list_line_adjustments(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartLineAdjustmentDto>, EngineError> {
        let sql = format!(
            "SELECT {LINE_ADJ_COLS} FROM cart_line_item_adjustments WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 1000"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_line_adjustment_row).collect()
    }

    pub async fn list_line_tax_lines(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartLineTaxLineDto>, EngineError> {
        let sql = format!(
            "SELECT {LINE_TAX_COLS} FROM cart_line_item_tax_lines WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 1000"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_line_tax_line_row).collect()
    }

    pub async fn list_shipping_methods(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartShippingMethodDto>, EngineError> {
        let sql = format!(
            "SELECT {SHIP_COLS} FROM cart_shipping_methods WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 100"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_shipping_method_row).collect()
    }

    pub async fn list_shipping_adjustments(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartShippingAdjustmentDto>, EngineError> {
        let sql = format!(
            "SELECT {SHIP_ADJ_COLS} FROM cart_shipping_method_adjustments WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 500"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_shipping_adjustment_row).collect()
    }

    pub async fn list_shipping_tax_lines(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartShippingTaxLineDto>, EngineError> {
        let sql = format!(
            "SELECT {SHIP_TAX_COLS} FROM cart_shipping_method_tax_lines WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 500"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_shipping_tax_line_row).collect()
    }

    pub async fn list_credit_lines(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartCreditLineDto>, EngineError> {
        let sql = format!(
            "SELECT {CREDIT_COLS} FROM cart_credit_lines WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 100"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_credit_line_row).collect()
    }

    pub async fn list_promo_codes(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Vec<CartPromoCodeDto>, EngineError> {
        let sql = format!(
            "SELECT {PROMO_COLS} FROM cart_promotion_codes WHERE shop_id = ? AND cart_id = ? ORDER BY created_at_ms ASC LIMIT 100"
        );
        let res = store.query_all(&sql, vec![shop_id.into(), cart_id.into()]).await?;
        res.rows.iter().map(decode_promo_code_row).collect()
    }

    /// Refreshes and persists canonical `context_hash_sha256` after hydrating server state.
    pub async fn sync_context_hash(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
        hash_sha256: &str,
    ) -> Result<(), EngineError> {
        let _ = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE carts SET context_hash_sha256 = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![hash_sha256.into(), shop_id.into(), cart_id.into()],
            )])
            .await?;
        Ok(())
    }

    pub fn guard_child_line_stmt(
        stmt: SqlStmt,
        _line_id: &CartLineItemId,
    ) -> SqlStmt {
        stmt
    }

    pub fn build_simple_outbox(event: DomainEvent) -> Result<OutboxMutation, EngineError> {
        OutboxMutation::from_event(event)
    }

    pub fn new_op_id() -> String {
        UlidId::new().to_string()
    }

    pub fn opt_sm_id(id: Option<&CartShippingMethodId>) -> SqlValue {
        opt_str_sql(id.map(|v| v.as_str()))
    }
}
