//! Admin CRUD, batch coupon, strategy rule, quote, checkout claim & reversal request models.

use crate::models_enums::{
    AllocationKind, BudgetType, CalcKind, CostBearer, ExclusiveScope, GstDiscountMode,
    PaymentOfferMismatchPolicy, PickerMode, PromoBitmask, PromoStatus, PromoType, PromotionLane,
    ReversalKind, RuleMatchPolicy, RuleScope, SelectionStrategy, SetDiscountScope, SetPackagerKey,
    SetSorterKey, SlabCalcKind, SlabKind, StackingMode, TargetSelection, TargetType,
};
use crate::models_inputs::ReturnItemQtyInput;
use crate::models_rules::RuleAstNode;
use crate::models::PromotionScheduleWindow;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use storeos_kernel::extensions::{
    StrategyAction, StrategyCondition, StrategyMatchMode, StrategyRuleKind,
};
use storeos_kernel::types::{
    CampaignId, CustomerId, PaymentOfferQuoteId, PromotionId, PromotionRedemptionId,
    StrategyRuleId,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCampaignRequest {
    pub seller_id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub campaign_identifier: String,
    #[serde(default)]
    pub restore_budget_on_return: bool,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub budget: Option<UpsertBudgetRequest>,
    #[serde(default = "default_json_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertBudgetRequest {
    pub budget_type: BudgetType,
    pub currency_code: Option<String>,
    #[serde(default)]
    pub allow_fx_conversion: bool,
    pub attribute_key: Option<String>,
    pub limit_minor: Option<i64>,
    pub limit_per_attr_minor: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateRuleInput {
    pub scope: RuleScope,
    #[serde(default)]
    pub match_policy: RuleMatchPolicy,
    pub attribute: String,
    pub operator: String,
    pub values: Vec<String>,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateSetGroupInput {
    pub group_key: String,
    pub packager_key: SetPackagerKey,
    #[serde(default)]
    pub sorter_key: SetSorterKey,
    pub min_value: i64,
    #[serde(default)]
    pub discount_scope: SetDiscountScope,
    pub filter_rules: Option<RuleAstNode>,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTierSlabInput {
    pub currency_code: Option<String>,
    pub slab_kind: SlabKind,
    pub min_val: i64,
    pub max_val: Option<i64>,
    pub calc_kind: SlabCalcKind,
    pub value: i64,
    pub free_variant_id: Option<String>,
    #[serde(default)]
    pub is_recursive: bool,
    #[serde(default)]
    pub apply_recursion_over: i64,
    #[serde(default)]
    pub recurse_every_qty: i64,
    #[serde(default = "default_true_req")]
    pub round_free_qty: bool,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateApplicationMethodInput {
    pub calc_kind: CalcKind,
    pub target_type: TargetType,
    pub allocation: Option<AllocationKind>,
    #[serde(default)]
    pub target_selection: TargetSelection,
    #[serde(default)]
    pub value_minor: i64,
    #[serde(default)]
    pub rate_bps: u16,
    pub max_discount_minor: Option<i64>,
    pub currency_code: Option<String>,
    pub apply_every_nth: Option<i64>,
    pub apply_to_quantity: Option<i64>,
    pub max_quantity: Option<i64>,
    pub buy_rules_min_quantity: Option<i64>,
    #[serde(default)]
    pub first_item_value: i64,
    #[serde(default)]
    pub additional_item_value: i64,
    #[serde(default)]
    pub threshold_minor: i64,
    pub gift_variant_id: Option<String>,
    #[serde(default)]
    pub gift_qty: i64,
    #[serde(default)]
    pub free_shipping_override: bool,
    #[serde(default)]
    pub picker_mode: PickerMode,
    pub margin_kind: Option<String>,
    #[serde(default)]
    pub margin_value: i64,
    #[serde(default = "default_json_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreatePromotionFullRequest {
    pub seller_id: Option<String>,
    pub campaign_id: Option<CampaignId>,
    pub code: Option<String>,
    pub promo_type: PromoType,
    pub status: Option<PromoStatus>,
    #[serde(default)]
    pub is_automatic: bool,
    #[serde(default)]
    pub is_tax_inclusive: bool,
    #[serde(default)]
    pub gst_discount_mode: GstDiscountMode,
    #[serde(default)]
    pub lane: PromotionLane,
    #[serde(default)]
    pub stacking_mode: StackingMode,
    #[serde(default)]
    pub exclusive_scope: ExclusiveScope,
    #[serde(default)]
    pub selection_strategy: SelectionStrategy,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub prevent_combination: bool,
    #[serde(default)]
    pub exclusion_ids: Vec<PromotionId>,
    #[serde(default)]
    pub bitmask: PromoBitmask,
    #[serde(default)]
    pub allow_fx_conversion: bool,
    #[serde(default)]
    pub allow_buy_item_as_target: bool,
    pub usage_limit: Option<i64>,
    pub per_customer_limit: Option<i64>,
    pub per_card_alias_limit: Option<i64>,
    #[serde(default)]
    pub only_for_staff: bool,
    #[serde(default)]
    pub skip_on_sale_items: bool,
    #[serde(default = "default_true_req")]
    pub stack_with_catalog_promos: bool,
    #[serde(default)]
    pub skip_on_b2b_negotiated: bool,
    #[serde(default = "default_true_req")]
    pub block_quotes_and_rfp: bool,
    #[serde(default)]
    pub payment_offer_mismatch_policy: PaymentOfferMismatchPolicy,
    #[serde(default)]
    pub cost_bearer: CostBearer,
    #[serde(default)]
    pub shared_platform_bps: u16,
    #[serde(default)]
    pub generate_shareable_path: bool,
    #[serde(default)]
    pub channel_ids: Vec<String>,
    #[serde(default)]
    pub country_codes: Vec<String>,
    #[serde(default)]
    pub currency_codes: Vec<String>,
    #[serde(default)]
    pub customer_group_ids: Vec<String>,
    #[serde(default)]
    pub customer_ids: Vec<CustomerId>,
    #[serde(default = "default_json_obj")]
    pub localized_labels: Value,
    #[serde(default)]
    pub schedules: Vec<PromotionScheduleWindow>,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub rule_ast: Option<RuleAstNode>,
    pub app_method: Option<CreateApplicationMethodInput>,
    #[serde(default)]
    pub rules: Vec<CreateRuleInput>,
    #[serde(default)]
    pub set_groups: Vec<CreateSetGroupInput>,
    #[serde(default)]
    pub tier_slabs: Vec<CreateTierSlabInput>,
    #[serde(default = "default_json_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCodeBatchRequest {
    pub promotion_id: PromotionId,
    pub pattern: String,
    pub requested_count: i64,
    #[serde(default = "default_one_req")]
    pub per_code_usage_limit: i64,
    #[serde(default = "default_hold_ttl_ms_req")]
    pub hold_ttl_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpsertStrategyRuleRequest {
    pub id: Option<StrategyRuleId>,
    pub expected_version: Option<i64>,
    pub name: String,
    pub rule_kind: StrategyRuleKind,
    pub match_mode: StrategyMatchMode,
    pub conditions: Vec<StrategyCondition>,
    pub extended_ast: Option<RuleAstNode>,
    pub action: StrategyAction,
    #[serde(default = "default_priority_100_req")]
    pub priority: i32,
    #[serde(default = "default_true_req")]
    pub is_active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePaymentOfferQuoteRequest {
    pub promotion_id: PromotionId,
    pub order_or_cart_id: String,
    pub instrument_fingerprint_raw: String,
    pub eligible_base_minor: i64,
    pub offer_discount_minor: i64,
    #[serde(default)]
    pub cashback_minor: i64,
    pub currency_code: String,
    pub ttl_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCheckoutPromoItem {
    pub promotion_id: PromotionId,
    pub promotion_code: Option<String>,
    pub claimed_discount_minor: i64,
    pub seller_cost_minor: i64,
    pub platform_cost_minor: i64,
    pub fx_rate_ppm: i64,
    pub seller_shares_json: String,
    pub hsn_gst_shares_json: String,
    pub line_shares_json: String,
    pub quote_id: Option<PaymentOfferQuoteId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCheckoutRequest {
    pub order_or_cart_id: String,
    pub order_group_id: Option<String>,
    pub customer_id: Option<CustomerId>,
    pub customer_identity_raw: Option<String>,
    pub card_alias_hmac: Option<String>,
    pub currency_code: String,
    pub items: Vec<ClaimCheckoutPromoItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReverseRedemptionRequest {
    pub redemption_id: PromotionRedemptionId,
    pub reversal_id: String,
    pub reversal_kind: ReversalKind,
    pub seller_id: Option<String>,
    pub returned_items: Vec<ReturnItemQtyInput>,
}

const fn default_true_req() -> bool {
    true
}
const fn default_one_req() -> i64 {
    1
}
const fn default_priority_100_req() -> i32 {
    100
}
const fn default_hold_ttl_ms_req() -> i64 {
    900_000
}
fn default_json_obj() -> Value {
    Value::Object(serde_json::Map::new())
}
