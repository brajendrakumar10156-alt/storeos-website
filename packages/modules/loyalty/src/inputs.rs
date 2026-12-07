//! Validated input structs for `storeos-loyalty`.

use crate::models::{ClawbackPolicy, LoyaltyEarnTrigger, LoyaltyRewardKind, LoyaltyRuleKind};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, LoyaltyProgramId, LoyaltyRewardId, OrderId,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveLoyaltyProgramInput {
    pub program_id: Option<LoyaltyProgramId>,
    pub currency_code: CurrencyCode,
    pub name: String,
    pub points_label: String,
    pub is_active: bool,
    pub is_default: bool,
    pub earn_points_per_unit: i64,
    pub spend_unit_minor: i64,
    pub min_order_minor: i64,
    pub redemption_value_per_point_minor: i64,
    pub min_redeem_points: i64,
    pub max_redeem_bps: i64,
    pub exclude_tax: bool,
    pub exclude_shipping: bool,
    pub exclude_giftcard_purchase: bool,
    pub exclude_credit_tender: bool,
    pub point_expiry_days: Option<i64>,
    pub hold_ttl_ms: Option<i64>,
    pub clawback_policy: ClawbackPolicy,
    pub earn_trigger_prepaid: Option<LoyaltyEarnTrigger>,
    pub earn_trigger_cod: Option<LoyaltyEarnTrigger>,
    pub tier_eval_window_days: Option<i64>,
    #[serde(default)]
    pub allow_tier_downgrade: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveLoyaltyTierInput {
    pub program_id: LoyaltyProgramId,
    pub slug: String,
    pub name: String,
    pub rank_order: i64,
    pub min_spend_minor: i64,
    pub earn_multiplier_bps: i64,
    #[serde(default)]
    pub extra_perks: Map<String, Value>,
    pub badge_color: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveLoyaltyRuleInput {
    pub program_id: LoyaltyProgramId,
    pub rule_kind: LoyaltyRuleKind,
    pub title: String,
    pub event_name: Option<String>,
    #[serde(default)]
    pub conditions: Map<String, Value>,
    pub bonus_points: i64,
    pub multiplier_bps: i64,
    pub max_points_cap: Option<i64>,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    #[serde(default)]
    pub once_per_customer: bool,
    pub is_active: bool,
    pub priority: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveLoyaltyRewardInput {
    pub program_id: LoyaltyProgramId,
    pub reward_kind: LoyaltyRewardKind,
    pub title: String,
    pub points_cost: i64,
    pub reward_value_minor: i64,
    pub discount_bps: i64,
    pub discount_cap_minor: Option<i64>,
    pub min_tier_rank: i64,
    pub stock_remaining: Option<i64>,
    pub is_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AwardOrderLoyaltyPointsInput {
    pub program_id: Option<LoyaltyProgramId>,
    pub customer_id: CustomerId,
    pub order_id: OrderId,
    pub currency_code: CurrencyCode,
    pub is_cod: bool,
    pub trigger: LoyaltyEarnTrigger,
    /// Gross order total inclusive of tax and shipping before `discount_minor` and program exclusions.
    pub items_gross_minor: i64,
    pub discount_minor: i64,
    pub tax_minor: i64,
    pub shipping_minor: i64,
    pub giftcard_purchase_minor: i64,
    pub credit_tender_paid_minor: i64,
    #[serde(default)]
    pub category_slugs: Vec<String>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AwardEventLoyaltyPointsInput {
    pub program_id: LoyaltyProgramId,
    pub customer_id: CustomerId,
    pub event_name: String,
    pub reference_id: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdjustLoyaltyPointsInput {
    pub program_id: LoyaltyProgramId,
    pub customer_id: CustomerId,
    pub points_delta: i64,
    pub expires_at_ms: Option<i64>,
    pub reason: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthorizeLoyaltyHoldInput {
    pub program_id: Option<LoyaltyProgramId>,
    pub customer_id: CustomerId,
    pub currency_code: CurrencyCode,
    pub holder_type: String,
    pub holder_id: String,
    pub points_requested: i64,
    pub order_payable_minor: i64,
    pub idempotency_key: String,
    pub ttl_ms_override: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RedeemLoyaltyRewardInput {
    pub reward_id: LoyaltyRewardId,
    pub customer_id: CustomerId,
    pub holder_type: String,
    pub holder_id: String,
    pub order_payable_minor: Option<i64>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessLoyaltyClawbackInput {
    pub program_id: Option<LoyaltyProgramId>,
    pub customer_id: CustomerId,
    pub currency_code: CurrencyCode,
    pub order_id: OrderId,
    pub revoke_earned_points: i64,
    pub restore_redeemed_points: i64,
    pub reverse_spend_minor: i64,
    pub reason: String,
    pub idempotency_key: String,
}
