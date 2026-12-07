//! Fail-closed SQLite row decoders for `carts`, addresses, lines, adjustments, tax lines,
//! shipping methods, and credit lines (`storeos-cart`).

use crate::models::{
    AddressKind, CartAddressDto, CartCreditLineDto, CartLineAdjustmentDto, CartLineItemDto,
    CartLineKind, CartLineTaxLineDto, CartRecordDto, CartShippingAdjustmentDto,
    CartShippingMethodDto, CartShippingTaxLineDto, CartStatus, CreditLineKind,
    LineItemTotalsBreakdown, ShippingMethodTotalsBreakdown, TaxComponent,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::db::SqlValue;
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn opt_str_sql(v: Option<&str>) -> SqlValue {
    match v {
        Some(s) => s.into(),
        None => SqlValue::Null,
    }
}

pub fn opt_i64_sql(v: Option<i64>) -> SqlValue {
    match v {
        Some(n) => n.into(),
        None => SqlValue::Null,
    }
}

fn parse_enum<T: FromStr>(raw: &str, code: &'static str, label: &str) -> Result<T, EngineError> {
    raw.parse::<T>().map_err(|_| EngineError::Validation {
        code,
        message: format!("Corrupt enum value '{raw}' for {label}"),
    })
}

pub fn decode_cart_row(row: &Map<String, Value>) -> Result<CartRecordDto, EngineError> {
    let curr_raw = row_str(row, "currency_code")?;
    let currency_code = CurrencyCode::parse(&curr_raw)?;
    let promos_raw = row_str(row, "applied_promo_codes_json")?;
    let applied_promo_codes: Vec<String> = serde_json::from_str(&promos_raw).map_err(|e| {
        EngineError::Permanent(format!("Corrupt applied_promo_codes_json: {e}"))
    })?;
    let status = parse_enum::<CartStatus>(&row_str(row, "status")?, "INVALID_CART_STATUS", "status")?;
    let stage_raw = row_i64(row, "abandoned_winback_stage")?;
    let abandoned_winback_stage = u8::try_from(stage_raw).map_err(|_| {
        EngineError::Permanent(format!("Invalid abandoned_winback_stage: {stage_raw}"))
    })?;

    Ok(CartRecordDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        store_id: row_opt_typed_id(row, "store_id")?,
        sales_channel_id: row_opt_typed_id(row, "sales_channel_id")?,
        region_id: row_opt_typed_id(row, "region_id")?,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        company_id: row_opt_typed_id(row, "company_id")?,
        preferred_stock_location_id: row_opt_typed_id(row, "preferred_stock_location_id")?,
        session_token_sha256: row_opt_str(row, "session_token_sha256"),
        email: row_opt_str(row, "email"),
        currency_code,
        locale: row_opt_str(row, "locale"),
        shipping_pincode: row_opt_str(row, "shipping_pincode"),
        tax_identifier_kind: row_opt_str(row, "tax_identifier_kind"),
        tax_identifier_value: row_opt_str(row, "tax_identifier_value"),
        tax_exemption_reason: row_opt_str(row, "tax_exemption_reason"),
        po_number: row_opt_str(row, "po_number"),
        po_document_ref: row_opt_str(row, "po_document_ref"),
        customer_note: row_opt_str(row, "customer_note"),
        free_shipping_threshold_minor: row_opt_i64(row, "free_shipping_threshold_minor"),
        applied_promo_codes,
        status,
        context_hash_sha256: row_opt_str(row, "context_hash_sha256"),
        abandoned_winback_stage,
        completion_claimed_at_ms: row_opt_i64(row, "completion_claimed_at_ms"),
        completed_at_ms: row_opt_i64(row, "completed_at_ms"),
        completed_order_id: row_opt_typed_id(row, "completed_order_id")?,
        completed_order_group_id: row_opt_typed_id(row, "completed_order_group_id")?,
        last_op_id: row_opt_str(row, "last_op_id"),
        version: row_i64(row, "version")?,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_cart_address_row(row: &Map<String, Value>) -> Result<CartAddressDto, EngineError> {
    let address_kind = parse_enum::<AddressKind>(
        &row_str(row, "address_kind")?,
        "INVALID_ADDRESS_KIND",
        "address_kind",
    )?;
    Ok(CartAddressDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        address_kind,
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
        phone: row_opt_str(row, "phone"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_cart_line_row(row: &Map<String, Value>) -> Result<CartLineItemDto, EngineError> {
    let line_kind = parse_enum::<CartLineKind>(
        &row_str(row, "line_kind")?,
        "INVALID_LINE_KIND",
        "line_kind",
    )?;
    Ok(CartLineItemDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        variant_id: row_opt_typed_id(row, "variant_id")?,
        product_id: row_opt_typed_id(row, "product_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        shipping_profile_id: row_opt_typed_id(row, "shipping_profile_id")?,
        parent_line_item_id: row_opt_typed_id(row, "parent_line_item_id")?,
        line_kind,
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
        quantity: row_i64(row, "quantity")?,
        min_purchase: row_i64(row, "min_purchase")?,
        max_purchase: row_opt_i64(row, "max_purchase"),
        purchase_steps: row_i64(row, "purchase_steps")?,
        unit_price_minor: row_i64(row, "unit_price_minor")?,
        compare_at_unit_price_minor: row_opt_i64(row, "compare_at_unit_price_minor"),
        unit_mrp_minor: row_opt_i64(row, "unit_mrp_minor"),
        requires_shipping: row_bool(row, "requires_shipping")?,
        is_discountable: row_bool(row, "is_discountable")?,
        is_giftcard: row_bool(row, "is_giftcard")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        is_custom_price: row_bool(row, "is_custom_price")?,
        is_custom_or_preorder: row_bool(row, "is_custom_or_preorder")?,
        on_sale_excluded_from_promo: row_bool(row, "on_sale_excluded_from_promo")?,
        line_checksum_sha256: row_str(row, "line_checksum_sha256")?,
        sort_order: row_i64(row, "sort_order")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        adjustments: Vec::new(),
        tax_lines: Vec::new(),
        totals: LineItemTotalsBreakdown::default(),
    })
}

pub fn decode_line_adjustment_row(
    row: &Map<String, Value>,
) -> Result<CartLineAdjustmentDto, EngineError> {
    Ok(CartLineAdjustmentDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        item_id: row_typed_id(row, "item_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        promotion_id: row_opt_typed_id(row, "promotion_id")?,
        code: row_opt_str(row, "code"),
        description: row_opt_str(row, "description"),
        amount_minor: row_i64(row, "amount_minor")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        provider_id: row_opt_str(row, "provider_id"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_line_tax_line_row(row: &Map<String, Value>) -> Result<CartLineTaxLineDto, EngineError> {
    let tax_component = parse_enum::<TaxComponent>(
        &row_str(row, "tax_component")?,
        "INVALID_TAX_COMPONENT",
        "tax_component",
    )?;
    Ok(CartLineTaxLineDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        item_id: row_typed_id(row, "item_id")?,
        tax_rate_id: row_opt_typed_id(row, "tax_rate_id")?,
        code: row_str(row, "code")?,
        description: row_opt_str(row, "description"),
        rate_ppm: row_i64(row, "rate_ppm")?,
        amount_minor: row_opt_i64(row, "amount_minor"),
        tax_component,
        provider_id: row_opt_str(row, "provider_id"),
        data: row_json_map(row, "data_json")?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_shipping_method_row(
    row: &Map<String, Value>,
) -> Result<CartShippingMethodDto, EngineError> {
    Ok(CartShippingMethodDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        shipping_option_id: row_opt_typed_id(row, "shipping_option_id")?,
        shipping_profile_id: row_opt_typed_id(row, "shipping_profile_id")?,
        collection_point_id: row_opt_typed_id(row, "collection_point_id")?,
        external_shipping_method_id: row_opt_str(row, "external_shipping_method_id"),
        name: row_str(row, "name")?,
        description: row_opt_str(row, "description"),
        amount_minor: row_i64(row, "amount_minor")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        data: row_json_map(row, "data_json")?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        adjustments: Vec::new(),
        tax_lines: Vec::new(),
        totals: ShippingMethodTotalsBreakdown::default(),
    })
}

pub fn decode_shipping_adjustment_row(
    row: &Map<String, Value>,
) -> Result<CartShippingAdjustmentDto, EngineError> {
    Ok(CartShippingAdjustmentDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        shipping_method_id: row_typed_id(row, "shipping_method_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        promotion_id: row_opt_typed_id(row, "promotion_id")?,
        code: row_opt_str(row, "code"),
        description: row_opt_str(row, "description"),
        amount_minor: row_i64(row, "amount_minor")?,
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        provider_id: row_opt_str(row, "provider_id"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_shipping_tax_line_row(
    row: &Map<String, Value>,
) -> Result<CartShippingTaxLineDto, EngineError> {
    let tax_component = parse_enum::<TaxComponent>(
        &row_str(row, "tax_component")?,
        "INVALID_TAX_COMPONENT",
        "tax_component",
    )?;
    Ok(CartShippingTaxLineDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        shipping_method_id: row_typed_id(row, "shipping_method_id")?,
        tax_rate_id: row_opt_typed_id(row, "tax_rate_id")?,
        code: row_str(row, "code")?,
        description: row_opt_str(row, "description"),
        rate_ppm: row_i64(row, "rate_ppm")?,
        amount_minor: row_opt_i64(row, "amount_minor"),
        tax_component,
        provider_id: row_opt_str(row, "provider_id"),
        data: row_json_map(row, "data_json")?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_credit_line_row(row: &Map<String, Value>) -> Result<CartCreditLineDto, EngineError> {
    let kind = parse_enum::<CreditLineKind>(&row_str(row, "kind")?, "INVALID_CREDIT_KIND", "kind")?;
    Ok(CartCreditLineDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        kind,
        reference: row_opt_str(row, "reference"),
        reference_id: row_opt_str(row, "reference_id"),
        code_or_label: row_str(row, "code_or_label")?,
        amount_minor: row_i64(row, "amount_minor")?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
