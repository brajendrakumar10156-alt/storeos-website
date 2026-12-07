//! D1/SQLite row decoders for rules, set groups, tier slabs, codes, redemptions, quotes, and strategy rules.

use crate::decoders::{decode_json_typed, decode_json_value, parse_enum};
use crate::models::{
    PaymentOfferQuoteRecord, PaymentQuoteStatus, PromoCodeStatus, PromotionCodeBatchRecord,
    PromotionCodeRecord, PromotionRedemptionRecord, PromotionRedemptionReversalRecord,
    PromotionRuleRecord, PromotionSetGroupDto, PromotionTierSlabDto, RedemptionStatus,
    ReversalKind, RuleMatchPolicy, RuleScope, SetDiscountScope, SetPackagerKey, SetSorterKey,
    SlabCalcKind, SlabKind, StoreStrategyRuleRecord,
};
use crate::models_rules::RuleAstNode;
use serde_json::{Map, Value};
use storeos_kernel::extensions::{
    StrategyAction, StrategyCondition, StrategyMatchMode, StrategyRuleKind,
};
use storeos_kernel::types::EngineError;
use storeos_mod_common::rows::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_str, row_typed_id,
};

pub fn decode_rule_row(
    r: &Map<String, Value>,
    values: Vec<String>,
) -> Result<PromotionRuleRecord, EngineError> {
    Ok(PromotionRuleRecord {
        id: row_typed_id(r, "id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        scope: parse_enum::<RuleScope>(&row_str(r, "scope")?, "INVALID_RULE_SCOPE")?,
        match_policy: parse_enum::<RuleMatchPolicy>(
            &row_str(r, "match_policy")?,
            "INVALID_RULE_MATCH_POLICY",
        )?,
        attribute: row_str(r, "attribute")?,
        operator: row_str(r, "operator")?,
        values,
        description: row_opt_str(r, "description"),
    })
}

pub fn decode_set_group_row(r: &Map<String, Value>) -> Result<PromotionSetGroupDto, EngineError> {
    let raw_filter = row_str(r, "filter_rules_json")?;
    let filter_rules = if raw_filter.trim().is_empty() || raw_filter.trim() == "null" {
        None
    } else {
        Some(decode_json_typed::<RuleAstNode>(
            &raw_filter,
            "CORRUPT_SET_GROUP_FILTER",
        )?)
    };
    let sort_order = i32::try_from(row_i64(r, "sort_order")?)
        .map_err(|_| EngineError::Permanent("Invalid set_group sort_order".to_string()))?;
    Ok(PromotionSetGroupDto {
        id: row_typed_id(r, "id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        group_key: row_str(r, "group_key")?,
        packager_key: parse_enum::<SetPackagerKey>(
            &row_str(r, "packager_key")?,
            "INVALID_PACKAGER_KEY",
        )?,
        sorter_key: parse_enum::<SetSorterKey>(&row_str(r, "sorter_key")?, "INVALID_SORTER_KEY")?,
        min_value: row_i64(r, "min_value")?,
        discount_scope: parse_enum::<SetDiscountScope>(
            &row_str(r, "discount_scope")?,
            "INVALID_SET_DISCOUNT_SCOPE",
        )?,
        filter_rules,
        sort_order,
    })
}

pub fn decode_tier_slab_row(r: &Map<String, Value>) -> Result<PromotionTierSlabDto, EngineError> {
    let sort_order = i32::try_from(row_i64(r, "sort_order")?)
        .map_err(|_| EngineError::Permanent("Invalid tier_slab sort_order".to_string()))?;
    Ok(PromotionTierSlabDto {
        id: row_typed_id(r, "id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        currency_code: row_opt_str(r, "currency_code"),
        slab_kind: parse_enum::<SlabKind>(&row_str(r, "slab_kind")?, "INVALID_SLAB_KIND")?,
        min_val: row_i64(r, "min_val")?,
        max_val: row_opt_i64(r, "max_val"),
        calc_kind: parse_enum::<SlabCalcKind>(
            &row_str(r, "calc_kind")?,
            "INVALID_SLAB_CALC_KIND",
        )?,
        value: row_i64(r, "value")?,
        free_variant_id: row_opt_str(r, "free_variant_id"),
        is_recursive: row_bool(r, "is_recursive")?,
        apply_recursion_over: row_i64(r, "apply_recursion_over")?,
        recurse_every_qty: row_i64(r, "recurse_every_qty")?,
        round_free_qty: row_bool(r, "round_free_qty")?,
        sort_order,
    })
}

pub fn decode_code_batch_row(
    r: &Map<String, Value>,
) -> Result<PromotionCodeBatchRecord, EngineError> {
    Ok(PromotionCodeBatchRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        pattern: row_str(r, "pattern")?,
        requested_count: row_i64(r, "requested_count")?,
        generated_count: row_i64(r, "generated_count")?,
        per_code_usage_limit: row_i64(r, "per_code_usage_limit")?,
        hold_ttl_ms: row_i64(r, "hold_ttl_ms")?,
        status: row_str(r, "status")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

pub fn decode_promo_code_row(r: &Map<String, Value>) -> Result<PromotionCodeRecord, EngineError> {
    Ok(PromotionCodeRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        batch_id: row_opt_typed_id(r, "batch_id")?,
        code_masked: row_str(r, "code_masked")?,
        status: parse_enum::<PromoCodeStatus>(&row_str(r, "status")?, "INVALID_CODE_STATUS")?,
        usage_limit: row_i64(r, "usage_limit")?,
        usage_claims_count: row_i64(r, "usage_claims_count")?,
        used_count: row_i64(r, "used_count")?,
        held_cart_id: row_opt_str(r, "held_cart_id"),
        held_until_ms: row_opt_i64(r, "held_until_ms"),
        claimed_by_customer_id: row_opt_str(r, "claimed_by_customer_id"),
        used_order_id: row_opt_str(r, "used_order_id"),
        version: row_i64(r, "version")?,
    })
}

pub fn decode_redemption_row(
    r: &Map<String, Value>,
) -> Result<PromotionRedemptionRecord, EngineError> {
    Ok(PromotionRedemptionRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        campaign_id: row_opt_typed_id(r, "campaign_id")?,
        promotion_code_id: row_opt_typed_id(r, "promotion_code_id")?,
        order_or_cart_id: row_str(r, "order_or_cart_id")?,
        order_group_id: row_opt_str(r, "order_group_id"),
        deduction_key: row_str(r, "deduction_key")?,
        customer_id: row_opt_str(r, "customer_id"),
        currency_code: row_str(r, "currency_code")?,
        fx_rate_ppm: row_i64(r, "fx_rate_ppm")?,
        status: parse_enum::<RedemptionStatus>(
            &row_str(r, "status")?,
            "INVALID_REDEMPTION_STATUS",
        )?,
        claimed_discount_minor: row_i64(r, "claimed_discount_minor")?,
        reversed_discount_minor: row_i64(r, "reversed_discount_minor")?,
        seller_cost_minor: row_i64(r, "seller_cost_minor")?,
        platform_cost_minor: row_i64(r, "platform_cost_minor")?,
        seller_shares_json: decode_json_value(&row_str(r, "seller_shares_json")?)?,
        hsn_gst_shares_json: decode_json_value(&row_str(r, "hsn_gst_shares_json")?)?,
        line_shares_json: decode_json_value(&row_str(r, "line_shares_json")?)?,
        version: row_i64(r, "version")?,
    })
}

pub fn decode_reversal_row(
    r: &Map<String, Value>,
) -> Result<PromotionRedemptionReversalRecord, EngineError> {
    Ok(PromotionRedemptionReversalRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        redemption_id: row_typed_id(r, "redemption_id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        reversal_idempotency_key: row_str(r, "reversal_idempotency_key")?,
        reversal_kind: parse_enum::<ReversalKind>(
            &row_str(r, "reversal_kind")?,
            "INVALID_REVERSAL_KIND",
        )?,
        seller_id: row_opt_str(r, "seller_id"),
        reversed_discount_minor: row_i64(r, "reversed_discount_minor")?,
        seller_reversed_minor: row_i64(r, "seller_reversed_minor")?,
        platform_reversed_minor: row_i64(r, "platform_reversed_minor")?,
        budget_restored: row_bool(r, "budget_restored")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

pub fn decode_payment_quote_row(
    r: &Map<String, Value>,
) -> Result<PaymentOfferQuoteRecord, EngineError> {
    Ok(PaymentOfferQuoteRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        promotion_id: row_typed_id(r, "promotion_id")?,
        order_or_cart_id: row_str(r, "order_or_cart_id")?,
        eligible_base_minor: row_i64(r, "eligible_base_minor")?,
        offer_discount_minor: row_i64(r, "offer_discount_minor")?,
        cashback_minor: row_i64(r, "cashback_minor")?,
        currency_code: row_str(r, "currency_code")?,
        status: parse_enum::<PaymentQuoteStatus>(&row_str(r, "status")?, "INVALID_QUOTE_STATUS")?,
        expires_at_ms: row_i64(r, "expires_at_ms")?,
        version: row_i64(r, "version")?,
    })
}

pub fn decode_strategy_rule_row(
    r: &Map<String, Value>,
) -> Result<StoreStrategyRuleRecord, EngineError> {
    let prio = i32::try_from(row_i64(r, "priority")?)
        .map_err(|_| EngineError::Permanent("Invalid strategy priority".to_string()))?;
    let extended_ast: Option<RuleAstNode> = row_opt_str(r, "extended_ast_json")
        .filter(|s| !s.trim().is_empty())
        .map(|s| decode_json_typed(&s, "CORRUPT_STRATEGY_EXT_AST"))
        .transpose()?;
    Ok(StoreStrategyRuleRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        name: row_str(r, "name")?,
        rule_kind: parse_strategy_rule_kind(&row_str(r, "rule_kind")?)?,
        match_mode: parse_strategy_match_mode(&row_str(r, "match_mode")?)?,
        conditions: decode_json_typed::<Vec<StrategyCondition>>(
            &row_str(r, "conditions_json")?,
            "CORRUPT_STRATEGY_CONDS",
        )?,
        extended_ast,
        action: decode_json_typed::<StrategyAction>(
            &row_str(r, "action_json")?,
            "CORRUPT_STRATEGY_ACTION",
        )?,
        priority: prio,
        is_active: row_bool(r, "is_active")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

fn parse_strategy_rule_kind(raw: &str) -> Result<StrategyRuleKind, EngineError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "CART_VALIDATION" => Ok(StrategyRuleKind::CartValidation),
        "PAYMENT_CUSTOMIZATION" => Ok(StrategyRuleKind::PaymentCustomization),
        "DELIVERY_CUSTOMIZATION" => Ok(StrategyRuleKind::DeliveryCustomization),
        _ => Err(EngineError::Validation {
            code: "INVALID_STRATEGY_RULE_KIND",
            message: format!("Unknown strategy rule_kind '{raw}'"),
        }),
    }
}

fn parse_strategy_match_mode(raw: &str) -> Result<StrategyMatchMode, EngineError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "ALL" => Ok(StrategyMatchMode::All),
        "ANY" => Ok(StrategyMatchMode::Any),
        _ => Err(EngineError::Validation {
            code: "INVALID_STRATEGY_MATCH_MODE",
            message: format!("Unknown strategy match_mode '{raw}'"),
        }),
    }
}
