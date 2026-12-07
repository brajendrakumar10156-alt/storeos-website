//! D1/SQLite repository (Part 1: `order_groups`, `orders`, versioned ledgers,
//! `hydrate_order`, `hydrate_order_group`, PO/RTO signal queries & OCC abort guard) (`storeos-order`).

use crate::decoders::{
    decode_credit_line_row, decode_line_adjustment_row, decode_line_tax_line_row,
    decode_order_address_row, decode_order_group_row, decode_order_item_joined_row,
    decode_order_row, decode_shipping_adjustment_row, decode_shipping_method_row,
    decode_shipping_tax_line_row, decode_summary_totals, decode_transaction_row,
};
use crate::engine_totals::decorate_order_totals;
use crate::models::{
    HydratedOrderDto, OrderAddressDto, OrderGroupDto, OrderLineAdjustmentDto, OrderLineTaxLineDto,
    OrderRecordDto, OrderShippingAdjustmentDto, OrderShippingTaxLineDto, OrderSummaryTotals,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use storeos_cart::decoders::opt_str_sql;
use storeos_cart::models::AddressKind;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    CartId, CustomerId, EngineError, OrderId, OrderItemId, OrderShippingMethodId, ShopId,
};
use storeos_mod_common::{row_i64, row_opt_str};

pub const ORDER_COLS: &str = "id, shop_id, order_group_id, parent_order_id, seller_id, cart_id, region_id, sales_channel_id, customer_id, company_id, display_id, custom_display_id, is_draft, origin, status, payment_status, fulfillment_status, is_locked, invoicing_closed, invoice_id, email, phone, currency_code, locale, payment_mode, rto_risk_score, rto_reasons_json, rto_global_hash_hit, cod_otp_required, guest_lookup_expires_at_ms, po_number, po_date_ms, ship_until_ms, tax_identifier_kind, tax_identifier_value, tax_exemption_reason, pack_weight_grams, pack_photo_b2_key, open_box_otp_verified, delivered_at_ms, expires_at_ms, canceled_at_ms, cancel_reason, completed_at_ms, archived_at_ms, archive_reason, no_notification, cogs_minor, margin_minor, customer_notes, internal_note, metadata_json, ledger_version, version, created_at_ms, updated_at_ms";

pub struct OrderRepository;

impl OrderRepository {
    /// Generates atomic OCC update + `order_locks` constraint abort guard so stale writes roll back D1 batches.
    pub fn build_occ_touch_stmts(
        shop_id: &ShopId,
        order_id: &OrderId,
        expected_version: i64,
        op_id: &str,
        now_ms: i64,
    ) -> [SqlStmt; 2] {
        let upd = SqlStmt::new(
            "UPDATE orders SET version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                op_id.into(),
                now_ms.into(),
                shop_id.into(),
                order_id.into(),
                expected_version.into(),
            ],
        );
        let guard = Self::build_occ_abort_guard(shop_id, order_id, op_id);
        [upd, guard]
    }

    pub fn build_occ_abort_guard(shop_id: &ShopId, order_id: &OrderId, op_id: &str) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO order_locks (order_id, shop_id, owner_token, expires_at_ms, updated_at_ms)
             SELECT ?, ?, NULL, 0, 0
             WHERE NOT EXISTS (
                 SELECT 1 FROM orders WHERE shop_id = ? AND id = ? AND last_op_id = ? AND deleted_at_ms IS NULL
             )",
            vec![
                order_id.into(),
                shop_id.into(),
                shop_id.into(),
                order_id.into(),
                op_id.into(),
            ],
        )
    }

    pub async fn find_order_record(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
    ) -> Result<Option<OrderRecordDto>, EngineError> {
        let sql = format!(
            "SELECT {ORDER_COLS} FROM orders WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), order_id.into()])
            .await?;
        row.as_ref().map(decode_order_row).transpose()
    }

    pub async fn find_order_by_cart(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Option<OrderRecordDto>, EngineError> {
        let sql = format!(
            "SELECT {ORDER_COLS} FROM orders WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), cart_id.into()])
            .await?;
        row.as_ref().map(decode_order_row).transpose()
    }

    pub async fn find_order_group_by_cart(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
    ) -> Result<Option<OrderGroupDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, display_id, customer_id, company_id, cart_id, currency_code, status, metadata_json, version, created_at_ms, updated_at_ms
                 FROM order_groups WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), cart_id.into()],
            )
            .await?;
        row.as_ref().map(decode_order_group_row).transpose()
    }

    pub async fn find_secret_token_hash(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
        column: &str,
    ) -> Result<Option<String>, EngineError> {
        let sql = match column {
            "guest_token_sha256" => "SELECT guest_token_sha256 AS tok FROM orders WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
            "cod_upi_swap_token_sha256" => "SELECT cod_upi_swap_token_sha256 AS tok FROM orders WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
            "pay_link_token_sha256" => "SELECT pay_link_token_sha256 AS tok FROM orders WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
            "open_box_otp_sha256" => "SELECT open_box_otp_sha256 AS tok FROM orders WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
            _ => {
                return Err(EngineError::Permanent(format!("Unsupported token col '{column}'")));
            }
        };
        let row = store
            .query_one_opt(sql, vec![shop_id.into(), order_id.into()])
            .await?;
        Ok(row.as_ref().and_then(|r| row_opt_str(r, "tok")))
    }

    pub async fn count_active_duplicate_po(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
        po_number: &str,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(1) AS cnt FROM orders
                 WHERE shop_id = ? AND customer_id = ? AND UPPER(po_number) = UPPER(?)
                   AND status NOT IN ('CANCELED', 'EXPIRED', 'ARCHIVED') AND deleted_at_ms IS NULL",
                vec![shop_id.into(), customer_id.into(), po_number.into()],
            )
            .await?;
        Ok(row.as_ref().and_then(|r| row_i64(r, "cnt").ok()).unwrap_or(0))
    }

    pub async fn count_prior_buyer_cancellations(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<u32, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(1) AS cnt FROM orders
                 WHERE shop_id = ? AND customer_id = ? AND status IN ('CANCELED', 'RTO_INITIATED', 'RTO_DELIVERED') AND deleted_at_ms IS NULL",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?;
        let cnt = row.as_ref().and_then(|r| row_i64(r, "cnt").ok()).unwrap_or(0);
        Ok(u32::try_from(cnt.max(0)).unwrap_or(u32::MAX))
    }

    /// Hydrates full order snapshot at `target_version` (defaulting to current `order.ledger_version`).
    pub async fn hydrate_order_at_version(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
        target_version: Option<i64>,
    ) -> Result<Option<HydratedOrderDto>, EngineError> {
        let Some(order) = Self::find_order_record(store, shop_id, order_id).await? else {
            return Ok(None);
        };
        let ver = target_version.unwrap_or(order.ledger_version);
        let base_params: Vec<SqlValue> = vec![shop_id.into(), order_id.into(), ver.into()];

        let addr_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, address_kind, customer_address_id, company, first_name, last_name, address_1, address_2, city, country_code, province, postal_code, gst_state_code, is_vague_landmark, courier_line, phone, metadata_json, created_at_ms, updated_at_ms
                 FROM order_addresses WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL",
                base_params.clone(),
            )
            .await?;
        let mut shipping_address: Option<OrderAddressDto> = None;
        let mut billing_address: Option<OrderAddressDto> = None;
        for row in &addr_rows.rows {
            let addr = decode_order_address_row(row)?;
            match addr.address_kind {
                AddressKind::Shipping => shipping_address = Some(addr),
                AddressKind::Billing => billing_address = Some(addr),
            }
        }

        let item_rows = store
            .query_all(
                "SELECT li.id, oi.id AS order_item_id, li.shop_id, li.order_id, oi.version, li.variant_id, li.product_id, li.seller_id, li.shipping_profile_id, li.parent_line_item_id, li.line_kind, li.title, li.subtitle, li.thumbnail, li.product_title, li.product_handle, li.product_type, li.product_collection, li.variant_sku, li.variant_barcode, li.variant_title, li.variant_option_values_json, li.hsn_code, li.tax_category, li.serial_imei, oi.unit_price_minor, oi.compare_at_unit_price_minor, li.unit_mrp_minor, li.cost_minor, oi.quantity, oi.fulfilled_quantity, oi.packed_quantity, oi.shipped_quantity, oi.delivered_quantity, oi.return_requested_quantity, oi.return_received_quantity, oi.return_dismissed_quantity, oi.written_off_quantity, oi.is_closed, li.requires_shipping, li.is_discountable, li.is_giftcard, li.is_tax_inclusive, li.is_custom_price, li.sort_index, li.metadata_json
                 FROM order_items oi
                 INNER JOIN order_line_items li ON li.shop_id = oi.shop_id AND li.order_id = oi.order_id AND li.id = oi.item_id
                 WHERE oi.shop_id = ? AND oi.order_id = ? AND oi.version = ? AND oi.deleted_at_ms IS NULL AND li.deleted_at_ms IS NULL
                 ORDER BY li.sort_index ASC, oi.id ASC",
                base_params.clone(),
            )
            .await?;
        let mut items = Vec::with_capacity(item_rows.rows.len());
        for row in &item_rows.rows {
            items.push(decode_order_item_joined_row(row)?);
        }

        let ladj_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, item_id, promotion_id, promotion_code, description, amount_minor, is_tax_inclusive, provider_id, metadata_json, created_at_ms
                 FROM order_line_adjustments WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL",
                base_params.clone(),
            )
            .await?;
        let mut ladj_map: HashMap<OrderItemId, Vec<OrderLineAdjustmentDto>> = HashMap::new();
        for row in &ladj_rows.rows {
            let adj = decode_line_adjustment_row(row)?;
            ladj_map.entry(adj.item_id.clone()).or_default().push(adj);
        }

        let ltax_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, item_id, tax_rate_id, code, description, rate_ppm, amount_minor, tax_component, provider_id, metadata_json, created_at_ms
                 FROM order_line_tax_lines WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL",
                base_params.clone(),
            )
            .await?;
        let mut ltax_map: HashMap<OrderItemId, Vec<OrderLineTaxLineDto>> = HashMap::new();
        for row in &ltax_rows.rows {
            let tl = decode_line_tax_line_row(row)?;
            ltax_map.entry(tl.item_id.clone()).or_default().push(tl);
        }
        for item in &mut items {
            if let Some(a) = ladj_map.remove(&item.order_item_id) {
                item.adjustments = a;
            }
            if let Some(t) = ltax_map.remove(&item.order_item_id) {
                item.tax_lines = t;
            }
        }

        let ship_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, seller_id, shipping_option_id, shipping_profile_id, collection_point_id, return_id, claim_id, exchange_id, name, description, amount_minor, is_tax_inclusive, is_custom_amount, data_json, metadata_json
                 FROM order_shipping_methods WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL",
                base_params.clone(),
            )
            .await?;
        let mut shipping_methods = Vec::with_capacity(ship_rows.rows.len());
        for row in &ship_rows.rows {
            shipping_methods.push(decode_shipping_method_row(row)?);
        }

        let sadj_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, shipping_method_id, promotion_id, promotion_code, description, amount_minor, is_tax_inclusive, provider_id, metadata_json, created_at_ms
                 FROM order_shipping_adjustments WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL",
                base_params.clone(),
            )
            .await?;
        let mut sadj_map: HashMap<OrderShippingMethodId, Vec<OrderShippingAdjustmentDto>> =
            HashMap::new();
        for row in &sadj_rows.rows {
            let adj = decode_shipping_adjustment_row(row)?;
            sadj_map
                .entry(adj.shipping_method_id.clone())
                .or_default()
                .push(adj);
        }

        let stax_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, shipping_method_id, tax_rate_id, code, description, rate_ppm, amount_minor, tax_component, provider_id, metadata_json, created_at_ms
                 FROM order_shipping_tax_lines WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL",
                base_params.clone(),
            )
            .await?;
        let mut stax_map: HashMap<OrderShippingMethodId, Vec<OrderShippingTaxLineDto>> =
            HashMap::new();
        for row in &stax_rows.rows {
            let tl = decode_shipping_tax_line_row(row)?;
            stax_map
                .entry(tl.shipping_method_id.clone())
                .or_default()
                .push(tl);
        }
        for sm in &mut shipping_methods {
            if let Some(a) = sadj_map.remove(&sm.id) {
                sm.adjustments = a;
            }
            if let Some(t) = stax_map.remove(&sm.id) {
                sm.tax_lines = t;
            }
        }

        let cred_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, kind, reference, reference_id, amount_minor, note, metadata_json, created_at_ms
                 FROM order_credit_lines WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL",
                base_params.clone(),
            )
            .await?;
        let mut credit_lines = Vec::with_capacity(cred_rows.rows.len());
        for row in &cred_rows.rows {
            credit_lines.push(decode_credit_line_row(row)?);
        }

        let tx_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, version, amount_minor, currency_code, reference, reference_id, return_id, claim_id, exchange_id, payment_collection_id, is_dispute_hold, note, metadata_json, created_at_ms
                 FROM order_transactions WHERE shop_id = ? AND order_id = ? AND version <= ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC",
                base_params.clone(),
            )
            .await?;
        let mut transactions = Vec::with_capacity(tx_rows.rows.len());
        for row in &tx_rows.rows {
            transactions.push(decode_transaction_row(row)?);
        }

        let sum_row = store
            .query_one_opt(
                "SELECT totals_json FROM order_summaries WHERE shop_id = ? AND order_id = ? AND version = ? AND deleted_at_ms IS NULL LIMIT 1",
                base_params,
            )
            .await?;
        let stored_sum: Option<OrderSummaryTotals> =
            sum_row.as_ref().map(decode_summary_totals).transpose()?;
        let restock_fee = stored_sum
            .as_ref()
            .map_or(0, |s| s.restocking_fee_total_minor);
        let exch_bonus = stored_sum
            .as_ref()
            .map_or(0, |s| s.exchange_bonus_total_minor);
        let orig_tot = stored_sum.as_ref().map(|s| s.original_order_total_minor);

        let mut hydrated = HydratedOrderDto {
            order,
            shipping_address,
            billing_address,
            items,
            shipping_methods,
            credit_lines,
            transactions,
            summary: stored_sum.unwrap_or_default(),
        };
        decorate_order_totals(&mut hydrated, restock_fee, exch_bonus, orig_tot)?;
        Ok(Some(hydrated))
    }

    pub async fn hydrate_order(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
    ) -> Result<Option<HydratedOrderDto>, EngineError> {
        Self::hydrate_order_at_version(store, shop_id, order_id, None).await
    }

    pub fn build_summary_upsert_stmt(
        shop_id: &ShopId,
        order_id: &OrderId,
        version: i64,
        summary: &OrderSummaryTotals,
        now_ms: i64,
    ) -> Result<SqlStmt, EngineError> {
        let sum_id = storeos_kernel::types::OrderSummaryId::new();
        let json_str = serde_json::to_string(summary)
            .map_err(|e| EngineError::Permanent(format!("Summary encode error: {e}")))?;
        Ok(SqlStmt::new(
            "INSERT INTO order_summaries (id, shop_id, order_id, version, totals_json, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(shop_id, order_id, version) DO UPDATE SET
               totals_json = excluded.totals_json, updated_at_ms = excluded.updated_at_ms",
            vec![
                (&sum_id).into(),
                shop_id.into(),
                order_id.into(),
                version.into(),
                json_str.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ))
    }

    pub fn serialize_map(map: &Map<String, Value>) -> String {
        Value::Object(map.clone()).to_string()
    }

    pub fn opt_str_param(v: Option<&str>) -> SqlValue {
        opt_str_sql(v)
    }
}
