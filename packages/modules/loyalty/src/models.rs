//! Domain models & enums for `storeos-loyalty` (Programs, Tiers, Rules, Rewards, Accounts, Lots, Holds, Ledger).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, LoyaltyAccountId, LoyaltyHoldId, LoyaltyLotId, LoyaltyProgramId,
    LoyaltyRewardId, LoyaltyRuleId, LoyaltySpendEventId, LoyaltyTierId, LoyaltyTxId, OrderId,
    ShopId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ClawbackPolicy {
    AllowNegativeDebt,
    BlockCancelIfSpent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum LoyaltyEarnTrigger {
    OnPlaced,
    OnPaid,
    OnDelivered,
    AfterReturnWindow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum LoyaltyRuleKind {
    OrderEarn,
    EventBonus,
    CategoryMultiplier,
    Milestone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum LoyaltyRewardKind {
    CheckoutCredit,
    CouponDiscount,
    StoreCreditConvert,
    FreeShipping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum LoyaltyLotSourceType {
    Order,
    Rule,
    RefundRestore,
    Admin,
    Merge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum LoyaltyHoldStatus {
    Held,
    Captured,
    Released,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum LoyaltyTxKind {
    Earn,
    Hold,
    Capture,
    Release,
    RedeemReward,
    Expire,
    Clawback,
    DebtSettle,
    Adjust,
    Merge,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyProgramDto {
    pub id: LoyaltyProgramId,
    pub shop_id: ShopId,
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
    pub hold_ttl_ms: i64,
    pub clawback_policy: ClawbackPolicy,
    pub earn_trigger_prepaid: LoyaltyEarnTrigger,
    pub earn_trigger_cod: LoyaltyEarnTrigger,
    pub tier_eval_window_days: Option<i64>,
    pub allow_tier_downgrade: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyTierDto {
    pub id: LoyaltyTierId,
    pub shop_id: ShopId,
    pub program_id: LoyaltyProgramId,
    pub slug: String,
    pub name: String,
    pub rank_order: i64,
    pub min_spend_minor: i64,
    pub earn_multiplier_bps: i64,
    pub extra_perks: Map<String, Value>,
    pub badge_color: Option<String>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyRuleDto {
    pub id: LoyaltyRuleId,
    pub shop_id: ShopId,
    pub program_id: LoyaltyProgramId,
    pub rule_kind: LoyaltyRuleKind,
    pub title: String,
    pub event_name: Option<String>,
    pub conditions: Map<String, Value>,
    pub bonus_points: i64,
    pub multiplier_bps: i64,
    pub max_points_cap: Option<i64>,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub once_per_customer: bool,
    pub is_active: bool,
    pub priority: i64,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyRewardDto {
    pub id: LoyaltyRewardId,
    pub shop_id: ShopId,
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
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyAccountDto {
    pub id: LoyaltyAccountId,
    pub shop_id: ShopId,
    pub program_id: LoyaltyProgramId,
    pub customer_id: CustomerId,
    pub currency_code: CurrencyCode,
    pub points_balance: i64,
    pub held_points: i64,
    pub debt_points: i64,
    pub available_points: i64,
    pub lifetime_earned: i64,
    pub lifetime_redeemed: i64,
    pub lifetime_spend_minor: i64,
    pub current_tier_id: Option<LoyaltyTierId>,
    pub current_tier_slug: Option<String>,
    pub current_tier_rank: i64,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyPointsLotDto {
    pub id: LoyaltyLotId,
    pub shop_id: ShopId,
    pub account_id: LoyaltyAccountId,
    pub program_id: LoyaltyProgramId,
    pub source_type: LoyaltyLotSourceType,
    pub source_id: Option<String>,
    pub points_issued: i64,
    pub points_remaining: i64,
    pub expires_at_ms: Option<i64>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyHoldDto {
    pub id: LoyaltyHoldId,
    pub shop_id: ShopId,
    pub account_id: LoyaltyAccountId,
    pub program_id: LoyaltyProgramId,
    pub reward_id: Option<LoyaltyRewardId>,
    pub idempotency_key: String,
    pub holder_type: String,
    pub holder_id: String,
    pub points_held: i64,
    pub value_minor: i64,
    pub status: LoyaltyHoldStatus,
    pub expires_at_ms: i64,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyTxDto {
    pub id: LoyaltyTxId,
    pub shop_id: ShopId,
    pub account_id: LoyaltyAccountId,
    pub idempotency_key: Option<String>,
    pub tx_kind: LoyaltyTxKind,
    pub points_delta: i64,
    pub balance_after: i64,
    pub debt_after: i64,
    pub lot_id: Option<LoyaltyLotId>,
    pub hold_id: Option<LoyaltyHoldId>,
    pub reference_type: Option<String>,
    pub reference_id: Option<String>,
    pub note: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltySpendEventDto {
    pub id: LoyaltySpendEventId,
    pub shop_id: ShopId,
    pub account_id: LoyaltyAccountId,
    pub program_id: LoyaltyProgramId,
    pub order_id: OrderId,
    pub currency_code: CurrencyCode,
    pub amount_minor: i64,
    pub occurred_at_ms: i64,
    pub idempotency_key: Option<String>,
}
