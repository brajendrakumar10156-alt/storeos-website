//! Safe SQL row decoders for Zones, Profiles, Options, Rules & Slabs (`storeos-fulfillment`).

use crate::models::{
    FulfillmentProviderDto, FulfillmentSetDto, FulfillmentSetType, GeoZoneDto, GeoZoneType,
    RuleOperator, ServiceZoneDto, ShippingOptionDto, ShippingOptionRuleDto, ShippingOptionTypeDto,
    ShippingPriceSlabDto, ShippingPriceType, ShippingProfileDto, ShippingProfileType, SlabCalcBasis,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise, row_str,
    row_typed_id,
};

fn parse_enum<T: FromStr>(raw: &str, code: &'static str) -> Result<T, EngineError> {
    raw.trim().parse::<T>().map_err(|_| EngineError::Validation {
        code,
        message: format!("Invalid stored enum value '{raw}'"),
    })
}

pub fn parse_json_str(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::Object(Map::new()))
}

pub fn decode_provider_row(r: &Map<String, Value>) -> Result<FulfillmentProviderDto, EngineError> {
    Ok(FulfillmentProviderDto {
        id: row_str(r, "id")?,
        is_enabled: row_bool(r, "is_enabled")?,
        capabilities: parse_json_str(&row_str(r, "capabilities_json")?),
    })
}

pub fn decode_fulfillment_set_row(
    r: &Map<String, Value>,
    service_zones: Vec<ServiceZoneDto>,
) -> Result<FulfillmentSetDto, EngineError> {
    Ok(FulfillmentSetDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        name: row_str(r, "name")?,
        set_type: parse_enum(&row_str(r, "set_type")?, "INVALID_SET_TYPE")?,
        service_zones,
        metadata: parse_json_str(&row_str(r, "metadata_json")?),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_service_zone_row(
    r: &Map<String, Value>,
    geo_zones: Vec<GeoZoneDto>,
) -> Result<ServiceZoneDto, EngineError> {
    Ok(ServiceZoneDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        fulfillment_set_id: row_typed_id(r, "fulfillment_set_id")?,
        name: row_str(r, "name")?,
        geo_zones,
        metadata: parse_json_str(&row_str(r, "metadata_json")?),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_geo_zone_row(r: &Map<String, Value>) -> Result<GeoZoneDto, EngineError> {
    Ok(GeoZoneDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        service_zone_id: row_typed_id(r, "service_zone_id")?,
        zone_type: parse_enum::<GeoZoneType>(&row_str(r, "zone_type")?, "INVALID_GEO_ZONE_TYPE")?,
        is_excluded: row_bool(r, "is_excluded")?,
        country_code: row_str(r, "country_code")?,
        province_code: row_opt_str(r, "province_code"),
        city: row_opt_str(r, "city"),
        postal_expression: row_opt_str(r, "postal_expression"),
        postal_range_start: row_opt_str(r, "postal_range_start"),
        postal_range_end: row_opt_str(r, "postal_range_end"),
        metadata: parse_json_str(&row_str(r, "metadata_json")?),
    })
}

pub fn decode_shipping_profile_row(r: &Map<String, Value>) -> Result<ShippingProfileDto, EngineError> {
    Ok(ShippingProfileDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        name: row_str(r, "name")?,
        profile_type: parse_enum::<ShippingProfileType>(
            &row_str(r, "profile_type")?,
            "INVALID_PROFILE_TYPE",
        )?,
        metadata: parse_json_str(&row_str(r, "metadata_json")?),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_shipping_option_type_row(
    r: &Map<String, Value>,
) -> Result<ShippingOptionTypeDto, EngineError> {
    Ok(ShippingOptionTypeDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        label: row_str(r, "label")?,
        description: row_opt_str(r, "description"),
        code: row_str(r, "code")?,
    })
}

pub fn decode_shipping_option_rule_row(
    r: &Map<String, Value>,
) -> Result<ShippingOptionRuleDto, EngineError> {
    Ok(ShippingOptionRuleDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        shipping_option_id: row_typed_id(r, "shipping_option_id")?,
        attribute: row_str(r, "attribute")?,
        operator: parse_enum::<RuleOperator>(&row_str(r, "operator")?, "INVALID_RULE_OP")?,
        value: parse_json_str(&row_str(r, "value_json")?),
    })
}

pub fn decode_shipping_price_slab_row(
    r: &Map<String, Value>,
) -> Result<ShippingPriceSlabDto, EngineError> {
    Ok(ShippingPriceSlabDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        shipping_option_id: row_typed_id(r, "shipping_option_id")?,
        calc_basis: parse_enum::<SlabCalcBasis>(&row_str(r, "calc_basis")?, "INVALID_SLAB_BASIS")?,
        from_value_minor: row_i64(r, "from_value_minor")?,
        to_value_minor: row_opt_i64(r, "to_value_minor"),
        base_price_minor: row_paise(r, "base_price_minor")?,
        per_unit_price_minor: row_paise(r, "per_unit_price_minor")?,
        unit_step_minor: row_i64(r, "unit_step_minor")?,
        margin_bps: u16::try_from(row_i64(r, "margin_bps")?).map_err(|_| EngineError::MathOverflow)?,
        fixed_margin_minor: row_i64(r, "fixed_margin_minor")?,
        sort_order: i32::try_from(row_i64(r, "sort_order")?).map_err(|_| EngineError::MathOverflow)?,
    })
}

pub fn decode_shipping_option_row(
    r: &Map<String, Value>,
    rules: Vec<ShippingOptionRuleDto>,
    slabs: Vec<ShippingPriceSlabDto>,
) -> Result<ShippingOptionDto, EngineError> {
    let cur = CurrencyCode::parse(&row_str(r, "currency_code")?)?;
    Ok(ShippingOptionDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        service_zone_id: row_typed_id(r, "service_zone_id")?,
        shipping_profile_id: row_opt_typed_id(r, "shipping_profile_id")?,
        shipping_option_type_id: row_typed_id(r, "shipping_option_type_id")?,
        provider_id: row_str(r, "provider_id")?,
        name: row_str(r, "name")?,
        price_type: parse_enum::<ShippingPriceType>(&row_str(r, "price_type")?, "INVALID_PRICE_TYPE")?,
        flat_amount_minor: row_paise(r, "flat_amount_minor")?,
        currency_code: cur,
        is_return: row_bool(r, "is_return")?,
        is_admin_only: row_bool(r, "is_admin_only")?,
        is_tax_inclusive: row_bool(r, "is_tax_inclusive")?,
        is_locked_contract: row_bool(r, "is_locked_contract")?,
        override_cost_minor: row_opt_i64(r, "override_cost_minor").map(Paise),
        volumetric_divisor: row_i64(r, "volumetric_divisor")?,
        free_over_minor: row_opt_i64(r, "free_over_minor").map(Paise),
        min_weight_grams: row_opt_i64(r, "min_weight_grams"),
        max_weight_grams: row_opt_i64(r, "max_weight_grams"),
        min_order_total_minor: row_opt_i64(r, "min_order_total_minor").map(Paise),
        max_order_total_minor: row_opt_i64(r, "max_order_total_minor").map(Paise),
        estimated_min_days: u16::try_from(row_i64(r, "estimated_min_days")?)
            .map_err(|_| EngineError::MathOverflow)?,
        estimated_max_days: u16::try_from(row_i64(r, "estimated_max_days")?)
            .map_err(|_| EngineError::MathOverflow)?,
        rules,
        slabs,
        data: parse_json_str(&row_str(r, "data_json")?),
        metadata: parse_json_str(&row_str(r, "metadata_json")?),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn set_type_ref() -> FulfillmentSetType {
    FulfillmentSetType::Shipping
}
