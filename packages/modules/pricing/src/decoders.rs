//! Fail-closed Cloudflare D1 / SQLite row decoders for all `storeos-pricing` tables.

use crate::models::{
    CurrencyPricingRuleDto, FormulaMode, PriceDto, PriceHistoryEntryDto, PriceListDto,
    PriceListRuleDto, PriceListStatus, PriceListType, PricePreferenceDto, PriceRuleDto,
    PriceRuleOperator, PriceSetDto,
};
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn decode_price_set_row(row: &Map<String, Value>) -> Result<PriceSetDto, EngineError> {
    Ok(PriceSetDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        variant_id: row_typed_id(row, "variant_id")?,
        title: row_opt_str(row, "title"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_price_list_row(row: &Map<String, Value>) -> Result<PriceListDto, EngineError> {
    Ok(PriceListDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        title: row_str(row, "title")?,
        description: row_opt_str(row, "description").unwrap_or_default(),
        list_type: PriceListType::parse(&row_str(row, "list_type")?)?,
        status: PriceListStatus::parse(&row_str(row, "status")?)?,
        precedence_priority: row_i64(row, "precedence_priority")?,
        merge_allowed: row_bool(row, "merge_allowed")?,
        starts_at_ms: row_opt_i64(row, "starts_at_ms"),
        ends_at_ms: row_opt_i64(row, "ends_at_ms"),
        rules_count: row_i64(row, "rules_count")?,
        rules: Vec::new(),
        product_ids: Vec::new(),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_price_list_rule_row(
    row: &Map<String, Value>,
) -> Result<PriceListRuleDto, EngineError> {
    let raw_json = row_str(row, "values_json")?;
    let values: Vec<String> = serde_json::from_str(&raw_json).map_err(|e| {
        EngineError::Permanent(format!("Corrupted price_list_rules.values_json: {e}"))
    })?;
    Ok(PriceListRuleDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        price_list_id: row_typed_id(row, "price_list_id")?,
        attribute: row_str(row, "attribute")?,
        values,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_price_row(row: &Map<String, Value>) -> Result<PriceDto, EngineError> {
    Ok(PriceDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        price_set_id: row_typed_id(row, "price_set_id")?,
        price_list_id: row_opt_typed_id(row, "price_list_id")?,
        title: row_opt_str(row, "title"),
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        amount_minor: row_i64(row, "amount_minor")?,
        raw_amount_str: row_str(row, "raw_amount_str")?,
        compare_at_minor: row_opt_i64(row, "compare_at_minor"),
        cost_minor: row_opt_i64(row, "cost_minor"),
        min_margin_minor: row_opt_i64(row, "min_margin_minor"),
        max_margin_minor: row_opt_i64(row, "max_margin_minor"),
        max_discount_bps: row_opt_i64(row, "max_discount_bps"),
        formula_mode: FormulaMode::parse(&row_str(row, "formula_mode")?)?,
        formula_bps: row_i64(row, "formula_bps")?,
        formula_round_multiple: row_opt_i64(row, "formula_round_multiple"),
        formula_surcharge_minor: row_i64(row, "formula_surcharge_minor")?,
        min_quantity: row_i64(row, "min_quantity")?,
        max_quantity: row_opt_i64(row, "max_quantity"),
        seller_id: row_opt_typed_id(row, "seller_id")?,
        rules_count: row_i64(row, "rules_count")?,
        rules: Vec::new(),
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_price_rule_row(row: &Map<String, Value>) -> Result<PriceRuleDto, EngineError> {
    Ok(PriceRuleDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        price_id: row_typed_id(row, "price_id")?,
        attribute: row_str(row, "attribute")?,
        value: row_str(row, "value")?,
        operator: PriceRuleOperator::parse(&row_str(row, "operator")?)?,
        priority: row_i64(row, "priority")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_price_pref_row(
    row: &Map<String, Value>,
) -> Result<PricePreferenceDto, EngineError> {
    Ok(PricePreferenceDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        attribute: row_str(row, "attribute")?,
        value: row_opt_str(row, "value"),
        is_tax_inclusive: row_bool(row, "is_tax_inclusive")?,
        default_tax_bps: row_i64(row, "default_tax_bps")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_curr_rule_row(
    row: &Map<String, Value>,
) -> Result<CurrencyPricingRuleDto, EngineError> {
    Ok(CurrencyPricingRuleDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        charm_ending_minor: row_opt_i64(row, "charm_ending_minor"),
        fx_margin_bps: row_i64(row, "fx_margin_bps")?,
        is_enabled: row_bool(row, "is_enabled")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_price_history_row(
    row: &Map<String, Value>,
) -> Result<PriceHistoryEntryDto, EngineError> {
    Ok(PriceHistoryEntryDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        price_set_id: row_typed_id(row, "price_set_id")?,
        variant_id: row_typed_id(row, "variant_id")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        amount_minor: row_i64(row, "amount_minor")?,
        compare_at_minor: row_opt_i64(row, "compare_at_minor"),
        seller_id: row_opt_typed_id(row, "seller_id")?,
        reason: row_str(row, "reason")?,
        recorded_at_ms: row_i64(row, "recorded_at_ms")?,
    })
}
