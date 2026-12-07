//! Persistent D1 entity models and aggregate types for `storeos-promotion`.

pub use crate::models_enums::*;
use crate::models_rules::RuleAstNode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use storeos_kernel::types::{
    CampaignBudgetId, CampaignBudgetUsageId, CampaignId, CustomerId, PaymentOfferQuoteId,
    PromotionAppMethodId, PromotionCodeBatchId, PromotionCodeId, PromotionId,
    PromotionRedemptionId, PromotionRuleId, PromotionSetGroupId, PromotionTierSlabId,
    RedemptionReversalId, ShopId, StrategyRuleId,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionScheduleWindow {
    pub starts_at_ms: i64,
    pub ends_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CampaignRecord {
    pub id: CampaignId,
    pub shop_id: ShopId,
    pub seller_id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub campaign_identifier: String,
    pub restore_budget_on_return: bool,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub metadata: Value,
    pub created_by: Option<String>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignBudgetRecord {
    pub id: CampaignBudgetId,
    pub shop_id: ShopId,
    pub campaign_id: CampaignId,
    pub budget_type: BudgetType,
    pub currency_code: Option<String>,
    pub allow_fx_conversion: bool,
    pub attribute_key: Option<String>,
    pub limit_minor: Option<i64>,
    pub used_minor: i64,
    pub limit_per_attr_minor: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignBudgetUsageRecord {
    pub id: CampaignBudgetUsageId,
    pub shop_id: ShopId,
    pub budget_id: CampaignBudgetId,
    pub attribute_value_hmac: String,
    pub attribute_value_masked: String,
    pub used_minor: i64,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotionRecord {
    pub id: PromotionId,
    pub shop_id: ShopId,
    pub seller_id: Option<String>,
    pub campaign_id: Option<CampaignId>,
    pub code: Option<String>,
    pub promo_type: PromoType,
    pub status: PromoStatus,
    pub is_automatic: bool,
    pub is_tax_inclusive: bool,
    pub gst_discount_mode: GstDiscountMode,
    pub lane: PromotionLane,
    pub stacking_mode: StackingMode,
    pub exclusive_scope: ExclusiveScope,
    pub selection_strategy: SelectionStrategy,
    pub priority: i32,
    pub prevent_combination: bool,
    pub exclusion_ids: Vec<PromotionId>,
    pub bitmask: PromoBitmask,
    pub allow_fx_conversion: bool,
    pub allow_buy_item_as_target: bool,
    pub usage_limit: Option<i64>,
    pub usage_claims_count: i64,
    pub used_count: i64,
    pub per_customer_limit: Option<i64>,
    pub per_card_alias_limit: Option<i64>,
    pub only_for_staff: bool,
    pub skip_on_sale_items: bool,
    pub stack_with_catalog_promos: bool,
    pub skip_on_b2b_negotiated: bool,
    pub block_quotes_and_rfp: bool,
    pub payment_offer_mismatch_policy: PaymentOfferMismatchPolicy,
    pub cost_bearer: CostBearer,
    pub shared_platform_bps: u16,
    pub shareable_path: Option<String>,
    pub channel_ids: Vec<String>,
    pub country_codes: Vec<String>,
    pub currency_codes: Vec<String>,
    pub customer_group_ids: Vec<String>,
    pub customer_ids: Vec<CustomerId>,
    pub localized_labels: Value,
    pub schedules: Vec<PromotionScheduleWindow>,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub rule_ast: Option<RuleAstNode>,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotionAppMethodRecord {
    pub id: PromotionAppMethodId,
    pub shop_id: ShopId,
    pub promotion_id: PromotionId,
    pub calc_kind: CalcKind,
    pub target_type: TargetType,
    pub allocation: Option<AllocationKind>,
    pub target_selection: TargetSelection,
    pub value_minor: i64,
    pub rate_bps: u16,
    pub max_discount_minor: Option<i64>,
    pub currency_code: Option<String>,
    pub apply_every_nth: Option<i64>,
    pub apply_to_quantity: Option<i64>,
    pub max_quantity: Option<i64>,
    pub buy_rules_min_quantity: Option<i64>,
    pub first_item_value: i64,
    pub additional_item_value: i64,
    pub threshold_minor: i64,
    pub gift_variant_id: Option<String>,
    pub gift_qty: i64,
    pub free_shipping_override: bool,
    pub picker_mode: PickerMode,
    pub margin_kind: Option<String>,
    pub margin_value: i64,
    pub metadata: Value,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionRuleRecord {
    pub id: PromotionRuleId,
    pub promotion_id: PromotionId,
    pub scope: RuleScope,
    pub match_policy: RuleMatchPolicy,
    pub attribute: String,
    pub operator: String,
    pub values: Vec<String>,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotionSetGroupDto {
    pub id: PromotionSetGroupId,
    pub promotion_id: PromotionId,
    pub group_key: String,
    pub packager_key: SetPackagerKey,
    pub sorter_key: SetSorterKey,
    pub min_value: i64,
    pub discount_scope: SetDiscountScope,
    pub filter_rules: Option<RuleAstNode>,
    pub sort_order: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionTierSlabDto {
    pub id: PromotionTierSlabId,
    pub promotion_id: PromotionId,
    pub currency_code: Option<String>,
    pub slab_kind: SlabKind,
    pub min_val: i64,
    pub max_val: Option<i64>,
    pub calc_kind: SlabCalcKind,
    pub value: i64,
    pub free_variant_id: Option<String>,
    pub is_recursive: bool,
    pub apply_recursion_over: i64,
    pub recurse_every_qty: i64,
    pub round_free_qty: bool,
    pub sort_order: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotionAggregate {
    pub promotion: PromotionRecord,
    pub campaign_budget: Option<CampaignBudgetRecord>,
    pub campaign_restore_on_return: bool,
    pub app_method: Option<PromotionAppMethodRecord>,
    pub rules: Vec<PromotionRuleRecord>,
    pub set_groups: Vec<PromotionSetGroupDto>,
    pub tier_slabs: Vec<PromotionTierSlabDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionCodeBatchRecord {
    pub id: PromotionCodeBatchId,
    pub shop_id: ShopId,
    pub promotion_id: PromotionId,
    pub pattern: String,
    pub requested_count: i64,
    pub generated_count: i64,
    pub per_code_usage_limit: i64,
    pub hold_ttl_ms: i64,
    pub status: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionCodeRecord {
    pub id: PromotionCodeId,
    pub shop_id: ShopId,
    pub promotion_id: PromotionId,
    pub batch_id: Option<PromotionCodeBatchId>,
    pub code_masked: String,
    pub status: PromoCodeStatus,
    pub usage_limit: i64,
    pub usage_claims_count: i64,
    pub used_count: i64,
    pub held_cart_id: Option<String>,
    pub held_until_ms: Option<i64>,
    pub claimed_by_customer_id: Option<String>,
    pub used_order_id: Option<String>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotionRedemptionRecord {
    pub id: PromotionRedemptionId,
    pub shop_id: ShopId,
    pub promotion_id: PromotionId,
    pub campaign_id: Option<CampaignId>,
    pub promotion_code_id: Option<PromotionCodeId>,
    pub order_or_cart_id: String,
    pub order_group_id: Option<String>,
    pub deduction_key: String,
    pub customer_id: Option<String>,
    pub currency_code: String,
    pub fx_rate_ppm: i64,
    pub status: RedemptionStatus,
    pub claimed_discount_minor: i64,
    pub reversed_discount_minor: i64,
    pub seller_cost_minor: i64,
    pub platform_cost_minor: i64,
    pub seller_shares_json: Value,
    pub hsn_gst_shares_json: Value,
    pub line_shares_json: Value,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionRedemptionReversalRecord {
    pub id: RedemptionReversalId,
    pub shop_id: ShopId,
    pub redemption_id: PromotionRedemptionId,
    pub promotion_id: PromotionId,
    pub reversal_idempotency_key: String,
    pub reversal_kind: ReversalKind,
    pub seller_id: Option<String>,
    pub reversed_discount_minor: i64,
    pub seller_reversed_minor: i64,
    pub platform_reversed_minor: i64,
    pub budget_restored: bool,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentOfferQuoteRecord {
    pub id: PaymentOfferQuoteId,
    pub shop_id: ShopId,
    pub promotion_id: PromotionId,
    pub order_or_cart_id: String,
    pub eligible_base_minor: i64,
    pub offer_discount_minor: i64,
    pub cashback_minor: i64,
    pub currency_code: String,
    pub status: PaymentQuoteStatus,
    pub expires_at_ms: i64,
    pub version: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogMaterializedDiscountRecord {
    pub id: String,
    pub shop_id: ShopId,
    pub variant_id: String,
    pub sales_channel_id: String,
    pub currency_code: String,
    pub promotion_id: PromotionId,
    pub discounted_unit_minor: i64,
    pub original_unit_minor: i64,
    pub stack_with_cart_promos: bool,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub is_dirty: bool,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreStrategyRuleRecord {
    pub id: StrategyRuleId,
    pub shop_id: ShopId,
    pub name: String,
    pub rule_kind: storeos_kernel::extensions::StrategyRuleKind,
    pub match_mode: storeos_kernel::extensions::StrategyMatchMode,
    pub conditions: Vec<storeos_kernel::extensions::StrategyCondition>,
    pub extended_ast: Option<RuleAstNode>,
    pub action: storeos_kernel::extensions::StrategyAction,
    pub priority: i32,
    pub is_active: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}
