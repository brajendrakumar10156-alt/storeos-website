//! Core versioned order ledger SQL builders (`orders`, `order_addresses`,
//! `order_line_items`, `order_items`, line adjustments & tax lines) (`storeos-order`).

use crate::models::{HydratedOrderDto, OrderAddressDto, OrderLineItemDto, OrderRecordDto};
use crate::repository::OrderRepository;
use crate::service_ledger_sql_ext::append_shipping_and_trailers_stmts;
use serde_json::Value;
use storeos_cart::decoders::{opt_i64_sql, opt_str_sql};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    EngineError, OrderAddressId, OrderLineAdjustmentId, OrderLineTaxLineId,
};

#[derive(Clone, Debug, Default)]
pub struct OrderSecretHashes {
    pub guest_token_sha256: Option<String>,
    pub cod_upi_swap_token_sha256: Option<String>,
    pub pay_link_token_sha256: Option<String>,
    pub open_box_otp_sha256: Option<String>,
    pub last_op_id: Option<String>,
}

pub fn build_insert_order_stmt(order: &OrderRecordDto, secrets: &OrderSecretHashes) -> SqlStmt {
    let reasons_json = Value::Array(order.rto_reasons.iter().cloned().map(Value::String).collect()).to_string();
    SqlStmt::new(
        "INSERT INTO orders (
            id, shop_id, order_group_id, parent_order_id, seller_id, cart_id, region_id,
            sales_channel_id, customer_id, company_id, display_id, custom_display_id, is_draft,
            origin, status, payment_status, fulfillment_status, is_locked, invoicing_closed, invoice_id,
            email, phone, currency_code, locale, payment_mode, rto_risk_score, rto_reasons_json,
            rto_global_hash_hit, cod_otp_required, guest_token_sha256, guest_lookup_expires_at_ms,
            cod_upi_swap_token_sha256, pay_link_token_sha256, open_box_otp_sha256, po_number,
            po_date_ms, ship_until_ms, tax_identifier_kind, tax_identifier_value, tax_exemption_reason,
            pack_weight_grams, pack_photo_b2_key, open_box_otp_verified, delivered_at_ms, expires_at_ms,
            canceled_at_ms, cancel_reason, completed_at_ms, archived_at_ms, archive_reason,
            no_notification, cogs_minor, margin_minor, customer_notes, internal_note, metadata_json,
            last_op_id, ledger_version, version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (
            ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
            ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
            ?, ?, ?, ?, ?, ?, ?, NULL
         )",
        vec![
            (&order.id).into(),
            (&order.shop_id).into(),
            opt_str_sql(order.order_group_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.parent_order_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.seller_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.cart_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.region_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.sales_channel_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.customer_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.company_id.as_ref().map(|v| v.as_str())),
            order.display_id.clone().into(),
            opt_str_sql(order.custom_display_id.as_deref()),
            order.is_draft.into(),
            order.origin.to_string().into(),
            order.status.to_string().into(),
            order.payment_status.to_string().into(),
            order.fulfillment_status.to_string().into(),
            order.is_locked.into(),
            order.invoicing_closed.into(),
            opt_str_sql(order.invoice_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(order.email.as_deref()),
            opt_str_sql(order.phone.as_deref()),
            order.currency_code.as_str().into(),
            opt_str_sql(order.locale.as_deref()),
            order.payment_mode.to_string().into(),
            order.rto_risk_score.into(),
            reasons_json.into(),
            order.rto_global_hash_hit.into(),
            order.cod_otp_required.into(),
            opt_str_sql(secrets.guest_token_sha256.as_deref()),
            opt_i64_sql(order.guest_lookup_expires_at_ms),
            opt_str_sql(secrets.cod_upi_swap_token_sha256.as_deref()),
            opt_str_sql(secrets.pay_link_token_sha256.as_deref()),
            opt_str_sql(secrets.open_box_otp_sha256.as_deref()),
            opt_str_sql(order.po_number.as_deref()),
            opt_i64_sql(order.po_date_ms),
            opt_i64_sql(order.ship_until_ms),
            opt_str_sql(order.tax_identifier_kind.as_deref()),
            opt_str_sql(order.tax_identifier_value.as_deref()),
            opt_str_sql(order.tax_exemption_reason.as_deref()),
            opt_i64_sql(order.pack_weight_grams),
            opt_str_sql(order.pack_photo_b2_key.as_deref()),
            order.open_box_otp_verified.into(),
            opt_i64_sql(order.delivered_at_ms),
            opt_i64_sql(order.expires_at_ms),
            opt_i64_sql(order.canceled_at_ms),
            opt_str_sql(order.cancel_reason.as_deref()),
            opt_i64_sql(order.completed_at_ms),
            opt_i64_sql(order.archived_at_ms),
            opt_str_sql(order.archive_reason.as_deref()),
            order.no_notification.into(),
            order.cogs_minor.into(),
            order.margin_minor.into(),
            opt_str_sql(order.customer_notes.as_deref()),
            opt_str_sql(order.internal_note.as_deref()),
            OrderRepository::serialize_map(&order.metadata).into(),
            opt_str_sql(secrets.last_op_id.as_deref()),
            order.ledger_version.into(),
            order.version.into(),
            order.created_at_ms.into(),
            order.updated_at_ms.into(),
        ],
    )
}

pub fn build_insert_address_stmt(addr: &OrderAddressDto) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO order_addresses (
            id, shop_id, order_id, version, address_kind, customer_address_id, company,
            first_name, last_name, address_1, address_2, city, country_code, province,
            postal_code, gst_state_code, is_vague_landmark, courier_line, phone, metadata_json,
            created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            (&addr.id).into(),
            (&addr.shop_id).into(),
            (&addr.order_id).into(),
            addr.version.into(),
            addr.address_kind.to_string().into(),
            opt_str_sql(addr.customer_address_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(addr.company.as_deref()),
            opt_str_sql(addr.first_name.as_deref()),
            opt_str_sql(addr.last_name.as_deref()),
            opt_str_sql(addr.address_1.as_deref()),
            opt_str_sql(addr.address_2.as_deref()),
            opt_str_sql(addr.city.as_deref()),
            addr.country_code.clone().into(),
            opt_str_sql(addr.province.as_deref()),
            opt_str_sql(addr.postal_code.as_deref()),
            opt_str_sql(addr.gst_state_code.as_deref()),
            addr.is_vague_landmark.into(),
            opt_str_sql(addr.courier_line.as_deref()),
            opt_str_sql(addr.phone.as_deref()),
            OrderRepository::serialize_map(&addr.metadata).into(),
            addr.created_at_ms.into(),
            addr.updated_at_ms.into(),
        ],
    )
}

pub fn build_insert_static_line_item_stmt(li: &OrderLineItemDto, now_ms: i64) -> SqlStmt {
    SqlStmt::new(
        "INSERT OR IGNORE INTO order_line_items (
            id, shop_id, order_id, variant_id, product_id, seller_id, shipping_profile_id,
            parent_line_item_id, line_kind, title, subtitle, thumbnail, product_title, product_handle,
            product_type, product_collection, variant_sku, variant_barcode, variant_title,
            variant_option_values_json, hsn_code, tax_category, serial_imei, unit_price_minor,
            compare_at_unit_price_minor, unit_mrp_minor, cost_minor, requires_shipping,
            is_discountable, is_giftcard, is_tax_inclusive, is_custom_price, sort_index,
            metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            (&li.id).into(),
            (&li.shop_id).into(),
            (&li.order_id).into(),
            opt_str_sql(li.variant_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(li.product_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(li.seller_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(li.shipping_profile_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(li.parent_line_item_id.as_ref().map(|v| v.as_str())),
            li.line_kind.to_string().into(),
            li.title.clone().into(),
            opt_str_sql(li.subtitle.as_deref()),
            opt_str_sql(li.thumbnail.as_deref()),
            opt_str_sql(li.product_title.as_deref()),
            opt_str_sql(li.product_handle.as_deref()),
            opt_str_sql(li.product_type.as_deref()),
            opt_str_sql(li.product_collection.as_deref()),
            opt_str_sql(li.variant_sku.as_deref()),
            opt_str_sql(li.variant_barcode.as_deref()),
            opt_str_sql(li.variant_title.as_deref()),
            OrderRepository::serialize_map(&li.variant_option_values).into(),
            opt_str_sql(li.hsn_code.as_deref()),
            li.tax_category.to_string().into(),
            opt_str_sql(li.serial_imei.as_deref()),
            li.unit_price_minor.into(),
            opt_i64_sql(li.compare_at_unit_price_minor),
            opt_i64_sql(li.unit_mrp_minor),
            li.cost_minor.into(),
            li.requires_shipping.into(),
            li.is_discountable.into(),
            li.is_giftcard.into(),
            li.is_tax_inclusive.into(),
            li.is_custom_price.into(),
            li.sort_index.into(),
            OrderRepository::serialize_map(&li.metadata).into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
}

pub fn build_insert_versioned_item_stmt(
    li: &OrderLineItemDto,
    target_version: i64,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO order_items (
            id, shop_id, order_id, version, item_id, unit_price_minor, compare_at_unit_price_minor,
            quantity, fulfilled_quantity, packed_quantity, shipped_quantity, delivered_quantity,
            return_requested_quantity, return_received_quantity, return_dismissed_quantity,
            written_off_quantity, is_closed, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            (&li.order_item_id).into(),
            (&li.shop_id).into(),
            (&li.order_id).into(),
            target_version.into(),
            (&li.id).into(),
            li.unit_price_minor.into(),
            opt_i64_sql(li.compare_at_unit_price_minor),
            li.quantity.into(),
            li.fulfilled_quantity.into(),
            li.packed_quantity.into(),
            li.shipped_quantity.into(),
            li.delivered_quantity.into(),
            li.return_requested_quantity.into(),
            li.return_received_quantity.into(),
            li.return_dismissed_quantity.into(),
            li.written_off_quantity.into(),
            li.is_closed.into(),
            OrderRepository::serialize_map(&li.metadata).into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
}

pub fn append_versioned_children_stmts(
    stmts: &mut Vec<SqlStmt>,
    hydrated: &HydratedOrderDto,
    target_version: i64,
    now_ms: i64,
) -> Result<(), EngineError> {
    for addr in [&hydrated.shipping_address, &hydrated.billing_address].into_iter().flatten() {
        let mut cloned = addr.clone();
        if cloned.version != target_version {
            cloned.id = OrderAddressId::new();
            cloned.version = target_version;
        }
        stmts.push(build_insert_address_stmt(&cloned));
    }

    for li in &hydrated.items {
        stmts.push(build_insert_static_line_item_stmt(li, now_ms));
        stmts.push(build_insert_versioned_item_stmt(li, target_version, now_ms));
        for adj in &li.adjustments {
            let aid = if target_version != li.version {
                OrderLineAdjustmentId::new()
            } else {
                adj.id.clone()
            };
            stmts.push(SqlStmt::new(
                "INSERT INTO order_line_adjustments (
                    id, shop_id, order_id, version, item_id, promotion_id, promotion_code,
                    description, amount_minor, is_tax_inclusive, provider_id, metadata_json,
                    created_at_ms, deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&aid).into(),
                    (&adj.shop_id).into(),
                    (&adj.order_id).into(),
                    target_version.into(),
                    (&li.order_item_id).into(),
                    opt_str_sql(adj.promotion_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(adj.promotion_code.as_deref()),
                    opt_str_sql(adj.description.as_deref()),
                    adj.amount_minor.into(),
                    adj.is_tax_inclusive.into(),
                    opt_str_sql(adj.provider_id.as_deref()),
                    OrderRepository::serialize_map(&adj.metadata).into(),
                    now_ms.into(),
                ],
            ));
        }
        for tl in &li.tax_lines {
            let tid = if target_version != li.version {
                OrderLineTaxLineId::new()
            } else {
                tl.id.clone()
            };
            stmts.push(SqlStmt::new(
                "INSERT INTO order_line_tax_lines (
                    id, shop_id, order_id, version, item_id, tax_rate_id, code, description,
                    rate_ppm, amount_minor, tax_component, provider_id, metadata_json, created_at_ms,
                    deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&tid).into(),
                    (&tl.shop_id).into(),
                    (&tl.order_id).into(),
                    target_version.into(),
                    (&li.order_item_id).into(),
                    opt_str_sql(tl.tax_rate_id.as_ref().map(|v| v.as_str())),
                    tl.code.clone().into(),
                    opt_str_sql(tl.description.as_deref()),
                    tl.rate_ppm.into(),
                    opt_i64_sql(tl.amount_minor),
                    tl.tax_component.to_string().into(),
                    opt_str_sql(tl.provider_id.as_deref()),
                    OrderRepository::serialize_map(&tl.metadata).into(),
                    now_ms.into(),
                ],
            ));
        }
    }

    append_shipping_and_trailers_stmts(stmts, hydrated, target_version, now_ms);
    stmts.push(OrderRepository::build_summary_upsert_stmt(
        &hydrated.order.shop_id,
        &hydrated.order.id,
        target_version,
        &hydrated.summary,
        now_ms,
    )?);
    Ok(())
}
