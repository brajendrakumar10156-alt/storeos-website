//! Fail-closed D1/SQLite row decoders for core order tables & versioned ledgers (`storeos-order`).

use crate::models::{
    OrderAddressDto, OrderCreditLineDto, OrderCreditLineKind, OrderFulfillmentStatus,
    OrderGroupDto, OrderLineAdjustmentDto, OrderLineItemDto, OrderLineTaxLineDto, OrderOrigin,
    OrderPaymentMode, OrderPaymentStatus, OrderRecordDto, OrderShippingAdjustmentDto,
    OrderShippingMethodDto, OrderShippingTaxLineDto, OrderStatus, OrderSummaryTotals,
    OrderTaxCategory, OrderTransactionDto,
};
use crate::validators::parse_enum;
use serde_json::{Map, Value};
use storeos_cart::models::{AddressKind, CartLineKind, TaxComponent};
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn decode_order_group_row(row: &Map<String, Value>) -> Result<OrderGroupDto, EngineError> {
    let curr_raw = row_str(row, "currency_code")?;
    Ok(OrderGroupDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        display_id: row_str(row, "display_id")?,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        company_id: row_opt_typed_id(row, "company_id")?,
        cart_id: row_opt_typed_id(row, "cart_id")?,
        currency_code: CurrencyCode::parse(&curr_raw)?,
        status: row_str(row, "status")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_order_row(row: &Map<String, Value>) -> Result<OrderRecordDto, EngineError> {
    let curr = CurrencyCode::parse(&row_str(row, "currency_code")?)?;
    let reasons_raw = row_str(row, "rto_reasons_json")?;
    let rto_reasons: Vec<String> = serde_json::from_str(&reasons_raw)
        .map_err(|e| EngineError::Permanent(format!("Corrupt rto_reasons_json: {e}")))?;

    Ok(OrderRecordDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_group_id: row_opt_typed_id(row, "order_group_id")?,
        parent_order_id: row_opt_typed_id(row, "parent_order_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        cart_id: row_opt_typed_id(row, "cart_id")?,
        region_id: row_opt_typed_id(row, "region_id")?,
        sales_channel_id: row_opt_typed_id(row, "sales_channel_id")?,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        company_id: row_opt_typed_id(row, "company_id")?,
        display_id: row_str(row, "display_id")?,
        custom_display_id: row_opt_str(row, "custom_display_id"),
        is_draft: row_bool(row, "is_draft")?,
        origin: parse_enum::<OrderOrigin>(&row_str(row, "origin")?, "INVALID_ORIGIN", "origin")?,
        status: parse_enum::<OrderStatus>(&row_str(row, "status")?, "INVALID_ORDER_STATUS", "status")?,
        payment_status: parse_enum::<OrderPaymentStatus>(
            &row_str(row, "payment_status")?,
            "INVALID_PAYMENT_STATUS",
            "payment_status",
        )?,
        fulfillment_status: parse_enum::<OrderFulfillmentStatus>(
            &row_str(row, "fulfillment_status")?,
            "INVALID_FULFILLMENT_STATUS",
            "fulfillment_status",
        )?,
        is_locked: row_bool(row, "is_locked")?,
        invoicing_closed: row_bool(row, "invoicing_closed")?,
        invoice_id: row_opt_typed_id(row, "invoice_id")?,
        email: row_opt_str(row, "email"),
        phone: row_opt_str(row, "phone"),
        currency_code: curr,
        locale: row_opt_str(row, "locale"),
        payment_mode: parse_enum::<OrderPaymentMode>(
            &row_str(row, "payment_mode")?,
            "INVALID_PAYMENT_MODE",
            "payment_mode",
        )?,
        rto_risk_score: row_i64(row, "rto_risk_score")?,
        rto_reasons,
        rto_global_hash_hit: row_bool(row, "rto_global_hash_hit")?,
        cod_otp_required: row_bool(row, "cod_otp_required")?,
        guest_lookup_expires_at_ms: row_opt_i64(row, "guest_lookup_expires_at_ms"),
        po_number: row_opt_str(row, "po_number"),
        po_date_ms: row_opt_i64(row, "po_date_ms"),
        ship_until_ms: row_opt_i64(row, "ship_until_ms"),
        tax_identifier_kind: row_opt_str(row, "tax_identifier_kind"),
        tax_identifier_value: row_opt_str(row, "tax_identifier_value"),
        tax_exemption_reason: row_opt_str(row, "tax_exemption_reason"),
        pack_weight_grams: row_opt_i64(row, "pack_weight_grams"),
        pack_photo_b2_key: row_opt_str(row, "pack_photo_b2_key"),
        open_box_otp_verified: row_bool(row, "open_box_otp_verified")?,
        delivered_at_ms: row_opt_i64(row, "delivered_at_ms"),
        expires_at_ms: row_opt_i64(row, "expires_at_ms"),
        canceled_at_ms: row_opt_i64(row, "canceled_at_ms"),
        cancel_reason: row_opt_str(row, "cancel_reason"),
        completed_at_ms: row_opt_i64(row, "completed_at_ms"),
        archived_at_ms: row_opt_i64(row, "archived_at_ms"),
        archive_reason: row_opt_str(row, "archive_reason"),
        no_notification: row_bool(row, "no_notification")?,
        cogs_minor: row_i64(row, "cogs_minor")?,
        margin_minor: row_i64(row, "margin_minor")?,
        customer_notes: row_opt_str(row, "customer_notes"),
        internal_note: row_opt_str(row, "internal_note"),
        metadata: row_json_map(row, "metadata_json")?,
        ledger_version: row_i64(row, "ledger_version")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_order_address_row(row: &Map<String, Value>) -> Result<OrderAddressDto, EngineError> {
    Ok(OrderAddressDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        address_kind: parse_enum::<AddressKind>(
            &row_str(row, "address_kind")?,
            "INVALID_ADDRESS_KIND",
            "address_kind",
        )?,
        customer_address_id: row_opt_typed_id(row, "customer_address_id")?,
        company: row_opt_str(row, "company"),
        first_name: row_opt_str(row, "first_name"),
        last_name: row_opt_str(row, "last_name"),
        address_1: row_opt_str(row, "address_1"),
        address_2: row_opt_str(row, "address_2"),
        city: row_opt_str(row, "city"),
        country_code: row_str(row, "country_code")?,
        province: row_opt_str(row, "province"),
        postal_code: row_opt_str(row, "postal_code"),
        gst_state_code: row_opt_str(row, "gst_state_code"),
        is_vague_landmark: row_bool(row, "is_vague_landmark")?,
        courier_line: row_opt_str(row, "courier_line"),
        phone: row_opt_str(row, "phone"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_order_item_joined_row(
    row: &Map<String, Value>,
) -> Result<OrderLineItemDto, EngineError> {
    Ok(OrderLineItemDto {
        id: row_typed_id(row, "id")?,
        order_item_id: row_typed_id(row, "order_item_id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        variant_id: row_opt_typed_id(row, "variant_id")?,
        product_id: row_opt_typed_id(row, "product_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        shipping_profile_id: row_opt_typed_id(row, "shipping_profile_id")?,
        parent_line_item_id: row_opt_typed_id(row, "parent_line_item_id")?,
        line_kind: parse_enum::<CartLineKind>(
            &row_str(row, "line_kind")?,
            "INVALID_LINE_KIND",
            "line_kind",
        )?,
        title: row_str(row, "title")?,
        subtitle: row_opt_str(row, "subtitle"),
        thumbnail: row_opt_str(row, "thumbnail"),
        product_title: row_opt_str(row, "product_title"),
        product_handle: row_opt_str(row, "product_handle"),
        product_type: row_opt_str(row, "product_type"),
        product_collection: row_opt_str(row, "product_collection"),
        variant_sku: row_opt_str(row, "variant_sku"),
        variant_barcode: row_opt_str(row, "variant_barcode"),
        variant_title: row_opt_str(row, "variant_title"),
        variant_option_values: row_json_map(row, "variant_option_values_json")?,
        hsn_code: row_opt_str(row, "hsn_code"),
        tax_category: parse_enum::<OrderTaxCategory>(
            &row_str(row, "tax_category")?,
            "INVALID_TAX_CATEGORY",
            "tax_category",
        )?,
        serial_imei: row_opt_str(row, "serial_imei"),
        unit_price_minor: row_i64(row, "unit_price_minor")?,
        compare_at_unit_price_minor: row_opt_i64(row, "compare_at_unit_price_minor"),
        unit_mrp_minor: row_opt_i64(row, "unit_mrp_minor"),
        cost_minor: row_i64(row, "cost_minor")?,
        quantity: row_i64(row, "quantity")?,
        fulfilled_quantity: row_i64(row, "fulfilled_quantity")?,
        packed_quantity: row_i64(row, "packed_quantity")?,
        shipped_quantity: row_i64(row, "shipped_quantity")?,
        delivered_quantity: row_i64(row, "delivered_quantity")?,
        return_requested_quantity: row_i64(row, "return_requested_quantity")?,
        return_received_quantity: row_i64(row, "return_received_quantity")?,
        return_dismissed_quantity: row_i64(row, "return_dismissed_quantity")?,
        written_off_quantity: row_i64(row, "written_off_quantity")?,
        is_closed: row_bool(row, "is_closed")?,
        requires_shipping: row_bool(row, "requires_shipping")?,
        is_discountable: row_bool(row, "is_discountable")?,
        is_giftcard: row_bool(row, "is_giftcard")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        is_custom_price: row_bool(row, "is_custom_price")?,
        sort_index: row_i64(row, "sort_index")?,
        metadata: row_json_map(row, "metadata_json")?,
        adjustments: Vec::new(),
        tax_lines: Vec::new(),
        totals: Default::default(),
    })
}

pub fn decode_line_adjustment_row(
    row: &Map<String, Value>,
) -> Result<OrderLineAdjustmentDto, EngineError> {
    Ok(OrderLineAdjustmentDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        item_id: row_typed_id(row, "item_id")?,
        promotion_id: row_opt_typed_id(row, "promotion_id")?,
        promotion_code: row_opt_str(row, "promotion_code"),
        description: row_opt_str(row, "description"),
        amount_minor: row_i64(row, "amount_minor")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        provider_id: row_opt_str(row, "provider_id"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_line_tax_line_row(
    row: &Map<String, Value>,
) -> Result<OrderLineTaxLineDto, EngineError> {
    Ok(OrderLineTaxLineDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        item_id: row_typed_id(row, "item_id")?,
        tax_rate_id: row_opt_typed_id(row, "tax_rate_id")?,
        code: row_str(row, "code")?,
        description: row_opt_str(row, "description"),
        rate_ppm: row_i64(row, "rate_ppm")?,
        amount_minor: row_opt_i64(row, "amount_minor"),
        tax_component: parse_enum::<TaxComponent>(
            &row_str(row, "tax_component")?,
            "INVALID_TAX_COMPONENT",
            "tax_component",
        )?,
        provider_id: row_opt_str(row, "provider_id"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_shipping_method_row(
    row: &Map<String, Value>,
) -> Result<OrderShippingMethodDto, EngineError> {
    Ok(OrderShippingMethodDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        shipping_option_id: row_opt_typed_id(row, "shipping_option_id")?,
        shipping_profile_id: row_opt_typed_id(row, "shipping_profile_id")?,
        collection_point_id: row_opt_typed_id(row, "collection_point_id")?,
        return_id: row_opt_typed_id(row, "return_id")?,
        claim_id: row_opt_typed_id(row, "claim_id")?,
        exchange_id: row_opt_typed_id(row, "exchange_id")?,
        name: row_str(row, "name")?,
        description: row_opt_str(row, "description"),
        amount_minor: row_i64(row, "amount_minor")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        is_custom_amount: row_bool(row, "is_custom_amount")?,
        data: row_json_map(row, "data_json")?,
        metadata: row_json_map(row, "metadata_json")?,
        adjustments: Vec::new(),
        tax_lines: Vec::new(),
        totals: Default::default(),
    })
}

pub fn decode_shipping_adjustment_row(
    row: &Map<String, Value>,
) -> Result<OrderShippingAdjustmentDto, EngineError> {
    Ok(OrderShippingAdjustmentDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        shipping_method_id: row_typed_id(row, "shipping_method_id")?,
        promotion_id: row_opt_typed_id(row, "promotion_id")?,
        promotion_code: row_opt_str(row, "promotion_code"),
        description: row_opt_str(row, "description"),
        amount_minor: row_i64(row, "amount_minor")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        provider_id: row_opt_str(row, "provider_id"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_shipping_tax_line_row(
    row: &Map<String, Value>,
) -> Result<OrderShippingTaxLineDto, EngineError> {
    Ok(OrderShippingTaxLineDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        shipping_method_id: row_typed_id(row, "shipping_method_id")?,
        tax_rate_id: row_opt_typed_id(row, "tax_rate_id")?,
        code: row_str(row, "code")?,
        description: row_opt_str(row, "description"),
        rate_ppm: row_i64(row, "rate_ppm")?,
        amount_minor: row_opt_i64(row, "amount_minor"),
        tax_component: parse_enum::<TaxComponent>(
            &row_str(row, "tax_component")?,
            "INVALID_TAX_COMPONENT",
            "tax_component",
        )?,
        provider_id: row_opt_str(row, "provider_id"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_credit_line_row(
    row: &Map<String, Value>,
) -> Result<OrderCreditLineDto, EngineError> {
    Ok(OrderCreditLineDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        kind: parse_enum::<OrderCreditLineKind>(
            &row_str(row, "kind")?,
            "INVALID_CREDIT_KIND",
            "kind",
        )?,
        reference: row_opt_str(row, "reference"),
        reference_id: row_opt_str(row, "reference_id"),
        amount_minor: row_i64(row, "amount_minor")?,
        note: row_opt_str(row, "note"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_transaction_row(
    row: &Map<String, Value>,
) -> Result<OrderTransactionDto, EngineError> {
    Ok(OrderTransactionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        version: row_i64(row, "version")?,
        amount_minor: row_i64(row, "amount_minor")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        reference: row_opt_str(row, "reference"),
        reference_id: row_opt_str(row, "reference_id"),
        return_id: row_opt_typed_id(row, "return_id")?,
        claim_id: row_opt_typed_id(row, "claim_id")?,
        exchange_id: row_opt_typed_id(row, "exchange_id")?,
        payment_collection_id: row_opt_typed_id(row, "payment_collection_id")?,
        is_dispute_hold: row_bool(row, "is_dispute_hold")?,
        note: row_opt_str(row, "note"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_summary_totals(row: &Map<String, Value>) -> Result<OrderSummaryTotals, EngineError> {
    let raw = row_str(row, "totals_json")?;
    serde_json::from_str(&raw)
        .map_err(|e| EngineError::Permanent(format!("Corrupt order_summaries.totals_json: {e}")))
}
