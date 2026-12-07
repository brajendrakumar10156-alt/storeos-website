//! D1/SQLite row decoders for campaigns, budgets, promotions, application methods, and materialized catalog rows.

use crate::models::{
    AllocationKind, CalcKind, CampaignBudgetRecord, CampaignBudgetUsageRecord,
    CampaignRecord, CatalogMaterializedDiscountRecord, CostBearer, ExclusiveScope, GstDiscountMode,
    PaymentOfferMismatchPolicy, PickerMode, PromoBitmask, PromoStatus, PromoType,
    PromotionAppMethodRecord, PromotionLane, PromotionRecord, PromotionScheduleWindow,
    SelectionStrategy, StackingMode, TargetSelection, TargetType,
};
use crate::models_rules::RuleAstNode;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::db::SqlValue;
use storeos_kernel::types::{CustomerId, EngineError, PromotionId};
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

pub fn parse_enum<T: FromStr>(raw: &str, code: &'static str) -> Result<T, EngineError> {
    T::from_str(raw.trim()).map_err(|_| EngineError::Validation {
        code,
        message: format!("Invalid enum value '{raw}'"),
    })
}

pub fn decode_json_typed<T: DeserializeOwned>(raw: &str, code: &'static str) -> Result<T, EngineError> {
    serde_json::from_str(raw).map_err(|e| EngineError::Validation {
        code,
        message: format!("Corrupt persisted JSON payload: {e}"),
    })
}

pub fn decode_json_value(raw: &str) -> Result<Value, EngineError> {
    if raw.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_str(raw).map_err(|e| {
        EngineError::Permanent(format!("Corrupt persisted JSON value: {e}"))
    })
}

pub fn decode_campaign_row(r: &Map<String, Value>) -> Result<CampaignRecord, EngineError> {
    Ok(CampaignRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_str(r, "seller_id"),
        name: row_str(r, "name")?,
        description: row_opt_str(r, "description"),
        campaign_identifier: row_str(r, "campaign_identifier")?,
        restore_budget_on_return: row_bool(r, "restore_budget_on_return")?,
        starts_at_ms: row_opt_i64(r, "starts_at_ms"),
        ends_at_ms: row_opt_i64(r, "ends_at_ms"),
        metadata: Value::Object(row_json_map(r, "metadata_json")?),
        created_by: row_opt_str(r, "created_by"),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_campaign_budget_row(r: &Map<String, Value>) -> Result<CampaignBudgetRecord, EngineError> {
    Ok(CampaignBudgetRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        campaign_id: row_typed_id(r, "campaign_id")?,
        budget_type: parse_enum(&row_str(r, "budget_type")?, "INVALID_BUDGET_TYPE")?,
        currency_code: row_opt_str(r, "currency_code"),
        allow_fx_conversion: row_bool(r, "allow_fx_conversion")?,
        attribute_key: row_opt_str(r, "attribute_key"),
        limit_minor: row_opt_i64(r, "limit_minor"),
        used_minor: row_i64(r, "used_minor")?,
        limit_per_attr_minor: row_opt_i64(r, "limit_per_attr_minor"),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_campaign_budget_usage_row(
    r: &Map<String, Value>,
) -> Result<CampaignBudgetUsageRecord, EngineError> {
    Ok(CampaignBudgetUsageRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        budget_id: row_typed_id(r, "budget_id")?,
        attribute_value_hmac: row_str(r, "attribute_value_hmac")?,
        attribute_value_masked: row_str(r, "attribute_value_masked")?,
        used_minor: row_i64(r, "used_minor")?,
        version: row_i64(r, "version")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_promotion_row(r: &Map<String, Value>) -> Result<PromotionRecord, EngineError> {
    let excl_raw: Vec<String> =
        decode_json_typed(&row_str(r, "exclusion_ids_json")?, "CORRUPT_EXCLUSION_IDS")?;
    let mut exclusion_ids = Vec::with_capacity(excl_raw.len());
    for s in excl_raw {
        exclusion_ids.push(PromotionId::parse(&s)?);
    }
    let cust_raw: Vec<String> =
        decode_json_typed(&row_str(r, "customer_ids_json")?, "CORRUPT_CUSTOMER_IDS")?;
    let mut customer_ids = Vec::with_capacity(cust_raw.len());
    for s in cust_raw {
        customer_ids.push(CustomerId::parse(&s)?);
    }
    let bits = u32::try_from(row_i64(r, "bitmask_flags")?)
        .map_err(|_| EngineError::Permanent("Invalid bitmask_flags sign/width".to_string()))?;
    let shared_bps = u16::try_from(row_i64(r, "shared_platform_bps")?)
        .map_err(|_| EngineError::Permanent("Invalid shared_platform_bps".to_string()))?;
    let prio = i32::try_from(row_i64(r, "priority")?)
        .map_err(|_| EngineError::Permanent("Invalid priority width".to_string()))?;
    let rule_ast: Option<RuleAstNode> = row_opt_str(r, "rule_ast_json")
        .filter(|s| !s.trim().is_empty())
        .map(|s| decode_json_typed(&s, "CORRUPT_RULE_AST"))
        .transpose()?;
    let schedules: Vec<PromotionScheduleWindow> =
        decode_json_typed(&row_str(r, "schedules_json")?, "CORRUPT_SCHEDULES")?;

    Ok(PromotionRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_str(r, "seller_id"),
        campaign_id: row_opt_typed_id(r, "campaign_id")?,
        code: row_opt_str(r, "code"),
        promo_type: parse_enum::<PromoType>(&row_str(r, "promo_type")?, "INVALID_PROMO_TYPE")?,
        status: parse_enum::<PromoStatus>(&row_str(r, "status")?, "INVALID_PROMO_STATUS")?,
        is_automatic: row_bool(r, "is_automatic")?,
        is_tax_inclusive: row_bool(r, "is_tax_inclusive")?,
        gst_discount_mode: parse_enum::<GstDiscountMode>(
            &row_str(r, "gst_discount_mode")?,
            "INVALID_GST_DISCOUNT_MODE",
        )?,
        lane: parse_enum::<PromotionLane>(&row_str(r, "lane")?, "INVALID_PROMOTION_LANE")?,
        stacking_mode: parse_enum::<StackingMode>(
            &row_str(r, "stacking_mode")?,
            "INVALID_STACKING_MODE",
        )?,
        exclusive_scope: parse_enum::<ExclusiveScope>(
            &row_str(r, "exclusive_scope")?,
            "INVALID_EXCLUSIVE_SCOPE",
        )?,
        selection_strategy: parse_enum::<SelectionStrategy>(
            &row_str(r, "selection_strategy")?,
            "INVALID_SELECTION_STRATEGY",
        )?,
        priority: prio,
        prevent_combination: row_bool(r, "prevent_combination")?,
        exclusion_ids,
        bitmask: PromoBitmask::from_bits_truncate(bits),
        allow_fx_conversion: row_bool(r, "allow_fx_conversion")?,
        allow_buy_item_as_target: row_bool(r, "allow_buy_item_as_target")?,
        usage_limit: row_opt_i64(r, "usage_limit"),
        usage_claims_count: row_i64(r, "usage_claims_count")?,
        used_count: row_i64(r, "used_count")?,
        per_customer_limit: row_opt_i64(r, "per_customer_limit"),
        per_card_alias_limit: row_opt_i64(r, "per_card_alias_limit"),
        only_for_staff: row_bool(r, "only_for_staff")?,
        skip_on_sale_items: row_bool(r, "skip_on_sale_items")?,
        stack_with_catalog_promos: row_bool(r, "stack_with_catalog_promos")?,
        skip_on_b2b_negotiated: row_bool(r, "skip_on_b2b_negotiated")?,
        block_quotes_and_rfp: row_bool(r, "block_quotes_and_rfp")?,
        payment_offer_mismatch_policy: parse_enum::<PaymentOfferMismatchPolicy>(
            &row_str(r, "payment_offer_mismatch_policy")?,
            "INVALID_OFFER_MISMATCH_POLICY",
        )?,
        cost_bearer: parse_enum::<CostBearer>(&row_str(r, "cost_bearer")?, "INVALID_COST_BEARER")?,
        shared_platform_bps: shared_bps,
        shareable_path: row_opt_str(r, "shareable_path"),
        channel_ids: decode_json_typed(&row_str(r, "channel_ids_json")?, "CORRUPT_CHANNELS")?,
        country_codes: decode_json_typed(&row_str(r, "country_codes_json")?, "CORRUPT_COUNTRIES")?,
        currency_codes: decode_json_typed(&row_str(r, "currency_codes_json")?, "CORRUPT_CURRENCIES")?,
        customer_group_ids: decode_json_typed(
            &row_str(r, "customer_group_ids_json")?,
            "CORRUPT_CUST_GROUPS",
        )?,
        customer_ids,
        localized_labels: decode_json_value(&row_str(r, "localized_labels_json")?)?,
        schedules,
        starts_at_ms: row_opt_i64(r, "starts_at_ms"),
        ends_at_ms: row_opt_i64(r, "ends_at_ms"),
        rule_ast,
        metadata: Value::Object(row_json_map(r, "metadata_json")?),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_app_method_row(
    r: &Map<String, Value>,
) -> Result<PromotionAppMethodRecord, EngineError> {
    let rate_bps = u16::try_from(row_i64(r, "rate_bps")?)
        .map_err(|_| EngineError::Permanent("Invalid rate_bps".to_string()))?;
    let allocation = row_opt_str(r, "allocation")
        .map(|s| parse_enum::<AllocationKind>(&s, "INVALID_ALLOCATION"))
        .transpose()?;
    Ok(PromotionAppMethodRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        calc_kind: parse_enum::<CalcKind>(&row_str(r, "calc_kind")?, "INVALID_CALC_KIND")?,
        target_type: parse_enum::<TargetType>(&row_str(r, "target_type")?, "INVALID_TARGET_TYPE")?,
        allocation,
        target_selection: parse_enum::<TargetSelection>(
            &row_str(r, "target_selection")?,
            "INVALID_TARGET_SELECTION",
        )?,
        value_minor: row_i64(r, "value_minor")?,
        rate_bps,
        max_discount_minor: row_opt_i64(r, "max_discount_minor"),
        currency_code: row_opt_str(r, "currency_code"),
        apply_every_nth: row_opt_i64(r, "apply_every_nth"),
        apply_to_quantity: row_opt_i64(r, "apply_to_quantity"),
        max_quantity: row_opt_i64(r, "max_quantity"),
        buy_rules_min_quantity: row_opt_i64(r, "buy_rules_min_quantity"),
        first_item_value: row_i64(r, "first_item_value")?,
        additional_item_value: row_i64(r, "additional_item_value")?,
        threshold_minor: row_i64(r, "threshold_minor")?,
        gift_variant_id: row_opt_str(r, "gift_variant_id"),
        gift_qty: row_i64(r, "gift_qty")?,
        free_shipping_override: row_bool(r, "free_shipping_override")?,
        picker_mode: parse_enum::<PickerMode>(&row_str(r, "picker_mode")?, "INVALID_PICKER_MODE")?,
        margin_kind: row_opt_str(r, "margin_kind"),
        margin_value: row_i64(r, "margin_value")?,
        metadata: Value::Object(row_json_map(r, "metadata_json")?),
        version: row_i64(r, "version")?,
    })
}

pub fn decode_materialized_discount_row(
    r: &Map<String, Value>,
) -> Result<CatalogMaterializedDiscountRecord, EngineError> {
    Ok(CatalogMaterializedDiscountRecord {
        id: row_str(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        variant_id: row_str(r, "variant_id")?,
        sales_channel_id: row_str(r, "sales_channel_id")?,
        currency_code: row_str(r, "currency_code")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        discounted_unit_minor: row_i64(r, "discounted_unit_minor")?,
        original_unit_minor: row_i64(r, "original_unit_minor")?,
        stack_with_cart_promos: row_bool(r, "stack_with_cart_promos")?,
        starts_at_ms: row_opt_i64(r, "starts_at_ms"),
        ends_at_ms: row_opt_i64(r, "ends_at_ms"),
        is_dirty: row_bool(r, "is_dirty")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}
