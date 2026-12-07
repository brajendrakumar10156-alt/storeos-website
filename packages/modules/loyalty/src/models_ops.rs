//! Composite operation outputs & quote views for `storeos-loyalty`.

use crate::models::{
    LoyaltyAccountDto, LoyaltyHoldDto, LoyaltyProgramDto, LoyaltyRewardDto, LoyaltyRewardKind,
    LoyaltyRuleDto, LoyaltyTierDto,
};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::LoyaltyLotId;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarnAwardOutcomeDto {
    pub account: LoyaltyAccountDto,
    pub trigger_deferred: bool,
    pub eligible_spend_minor: i64,
    pub raw_earned_points: i64,
    pub debt_settled_points: i64,
    pub net_credited_points: i64,
    pub created_lot_id: Option<LoyaltyLotId>,
    pub tier_upgraded_to: Option<String>,
    pub rolling_spend_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltySummaryViewDto {
    pub program: LoyaltyProgramDto,
    pub account: LoyaltyAccountDto,
    pub active_tier: Option<LoyaltyTierDto>,
    pub next_tier: Option<LoyaltyTierDto>,
    pub rolling_spend_minor: i64,
    pub points_needed_to_next_tier_minor: i64,
    pub tiers: Vec<LoyaltyTierDto>,
    pub rules: Vec<LoyaltyRuleDto>,
    pub rewards: Vec<LoyaltyRewardDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoyaltyCheckoutQuoteDto {
    pub available_points: i64,
    pub max_redeemable_points_for_order: i64,
    pub point_value_minor: i64,
    pub max_credit_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeemRewardOutcomeDto {
    pub account: LoyaltyAccountDto,
    pub hold: Option<LoyaltyHoldDto>,
    pub reward_kind: LoyaltyRewardKind,
    pub is_pretax_tax_reducing: bool,
    pub points_spent: i64,
    pub benefit_value_minor: i64,
    pub discount_bps: i64,
    pub discount_cap_minor: Option<i64>,
    pub store_credit_credited_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClawbackOutcomeDto {
    pub account: LoyaltyAccountDto,
    pub restored_redeemed_points: i64,
    pub clawed_back_earned_points: i64,
    pub added_debt_points: i64,
    pub tier_downgraded_to: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeLoyaltyOutcomeDto {
    pub target_account: LoyaltyAccountDto,
    pub transferred_lots: i64,
    pub merged_points: i64,
}
