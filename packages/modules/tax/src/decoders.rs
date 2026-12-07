//! D1/SQLite row decoders for core multi-jurisdiction tax entities (`storeos-tax`).

use crate::models::{
    TaxLineDto, TaxLineTargetKind, TaxProviderCapabilities, TaxProviderDto, TaxRateDto,
    TaxRateRuleDto, TaxRateRuleReference, TaxRegionDto, TaxScope, TaxabilityReason,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use storeos_kernel::db::SqlValue;
use storeos_kernel::types::EngineError;
use storeos_mod_common::rows::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn opt_text_sql(v: Option<&str>) -> SqlValue {
    match v {
        Some(s) => SqlValue::Text(s.to_string()),
        None => SqlValue::Null,
    }
}

pub fn opt_i64_sql(v: Option<i64>) -> SqlValue {
    match v {
        Some(n) => SqlValue::Int(n),
        None => SqlValue::Null,
    }
}

pub fn opt_bool_i64_sql(v: Option<bool>) -> SqlValue {
    match v {
        Some(b) => SqlValue::Int(i64::from(b)),
        None => SqlValue::Null,
    }
}

pub fn decode_json_typed<T: DeserializeOwned>(raw: &str, code: &'static str) -> Result<T, EngineError> {
    serde_json::from_str(raw).map_err(|e| EngineError::Validation {
        code,
        message: format!("Corrupt persisted JSON payload: {e}"),
    })
}

pub fn decode_provider_row(r: &Map<String, Value>) -> Result<TaxProviderDto, EngineError> {
    let caps_json = row_str(r, "capabilities_json")?;
    let caps: TaxProviderCapabilities = decode_json_typed(&caps_json, "CORRUPT_PROVIDER_CAPS")?;
    Ok(TaxProviderDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        provider_id: row_str(r, "provider_id")?,
        name: row_str(r, "name")?,
        is_enabled: row_bool(r, "is_enabled")?,
        is_system: row_bool(r, "is_system")?,
        capabilities: caps,
        config_masked: row_json_map(r, "config_masked_json")?,
        has_credentials: row_opt_str(r, "sealed_credentials").is_some(),
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_tax_region_row(r: &Map<String, Value>) -> Result<TaxRegionDto, EngineError> {
    Ok(TaxRegionDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        country_code: row_str(r, "country_code")?,
        province_code: row_opt_str(r, "province_code"),
        postal_pattern: row_opt_str(r, "postal_pattern"),
        postal_range_start: row_opt_i64(r, "postal_range_start"),
        postal_range_end: row_opt_i64(r, "postal_range_end"),
        parent_id: row_opt_typed_id(r, "parent_id")?,
        provider_id: row_opt_str(r, "provider_id"),
        default_combinable: row_bool(r, "default_combinable")?,
        default_tax_rate_ppm: row_i64(r, "default_tax_rate_ppm")?,
        metadata: row_json_map(r, "metadata_json")?,
        created_by: row_opt_str(r, "created_by"),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(r, "deleted_at_ms"),
    })
}

pub fn decode_tax_rate_row(r: &Map<String, Value>) -> Result<TaxRateDto, EngineError> {
    let inc = row_opt_i64(r, "price_include_override").map(|v| v != 0);
    Ok(TaxRateDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        tax_region_id: row_typed_id(r, "tax_region_id")?,
        name: row_str(r, "name")?,
        code: row_str(r, "code")?,
        rate_ppm: row_i64(r, "rate_ppm")?,
        cess_ppm: row_i64(r, "cess_ppm")?,
        fixed_per_qty_minor: row_i64(r, "fixed_per_qty_minor")?,
        tax_scope: TaxScope::parse(&row_str(r, "tax_scope")?)?,
        is_default: row_bool(r, "is_default")?,
        is_combinable: row_bool(r, "is_combinable")?,
        is_compound: row_bool(r, "is_compound")?,
        price_include_override: inc,
        customer_group_id: row_opt_str(r, "customer_group_id"),
        effective_from_ms: row_opt_i64(r, "effective_from_ms"),
        expires_at_ms: row_opt_i64(r, "expires_at_ms"),
        metadata: row_json_map(r, "metadata_json")?,
        created_by: row_opt_str(r, "created_by"),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(r, "deleted_at_ms"),
    })
}

pub fn decode_tax_rate_rule_row(r: &Map<String, Value>) -> Result<TaxRateRuleDto, EngineError> {
    Ok(TaxRateRuleDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        tax_rate_id: row_typed_id(r, "tax_rate_id")?,
        reference: TaxRateRuleReference::parse(&row_str(r, "reference")?)?,
        reference_id: row_str(r, "reference_id")?,
        metadata: row_json_map(r, "metadata_json")?,
        created_by: row_opt_str(r, "created_by"),
        created_at_ms: row_i64(r, "created_at_ms")?,
        deleted_at_ms: row_opt_i64(r, "deleted_at_ms"),
    })
}

pub fn decode_tax_line_row(r: &Map<String, Value>) -> Result<TaxLineDto, EngineError> {
    let data: Value = decode_json_typed(&row_str(r, "data_json")?, "CORRUPT_TAX_LINE_DATA")?;
    Ok(TaxLineDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        target_kind: TaxLineTargetKind::parse(&row_str(r, "target_kind")?)?,
        target_id: row_str(r, "target_id")?,
        order_or_cart_id: row_str(r, "order_or_cart_id")?,
        provider_id: row_str(r, "provider_id")?,
        tax_rate_id: row_opt_typed_id(r, "tax_rate_id")?,
        code: row_str(r, "code")?,
        description: row_opt_str(r, "description"),
        rate_ppm: row_i64(r, "rate_ppm")?,
        amount_minor: row_i64(r, "amount_minor")?,
        is_inclusive: row_bool(r, "is_inclusive")?,
        is_manual: row_bool(r, "is_manual")?,
        is_frozen: row_bool(r, "is_frozen")?,
        taxability_reason: TaxabilityReason::parse(&row_str(r, "taxability_reason")?)?,
        country_code: row_str(r, "country_code")?,
        state_code: row_opt_str(r, "state_code"),
        original_tax_line_id: row_opt_typed_id(r, "original_tax_line_id")?,
        data,
        metadata: row_json_map(r, "metadata_json")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}
