//! Core DTOs, dynamic plan quota maps & cryptographic keys for `storeos-platform-billing`.

pub use crate::models_enums::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use storeos_kernel::types::{
    CurrencyCode, Paise, PlatformCouponId, PlatformMandateId, PlatformPartnerId, PlatformPlanId,
    PlatformSubscriptionId, SecretString, ShopId,
};
use storeos_mod_common::{AnchorDayPolicy, BillingInterval};

pub const DEFAULT_RBI_AFA_LIMIT_MINOR: i64 = 1_500_000;
pub const DEFAULT_PRE_DEBIT_LEAD_HOURS: i64 = 26;
pub const MIN_RBI_PRE_DEBIT_LEAD_HOURS: i64 = 24;
pub const PORTAL_SECRET_TTL_MS: i64 = 15 * 60 * 1_000;

/// Sealing and blind-index keys passed at runtime (`0` plaintext keys persisted).
#[derive(Clone, Debug)]
pub struct PlatformCryptoKeys {
    pub master_seal_key: SecretString,
    pub hmac_index_key: SecretString,
}

/// Multi-currency plan rate entry inside `prices_json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCurrencyPriceEntry {
    pub price_minor: i64,
    pub intro_price_minor: Option<i64>,
}

/// Dynamic resource overage rate entry inside `overage_rates_json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceOverageRateSpec {
    pub block_units: i64,
    pub default_minor_per_block: i64,
    #[serde(default)]
    pub per_currency_minor: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformGlobalControlsDto {
    pub self_signup_enabled: bool,
    pub turnstile_required_on_signup: bool,
    pub allow_new_free_trials: bool,
    pub allow_ai_generation: bool,
    pub allow_custom_domains: bool,
    pub maintenance_mode: bool,
    pub usd_inr_effective_rate_bps: u32,
    pub seller_legal_name: String,
    pub seller_gstin: Option<String>,
    pub seller_state_code: String,
    pub seller_lut_number: Option<String>,
    pub seller_lut_valid_from_ms: Option<i64>,
    pub seller_lut_valid_until_ms: Option<i64>,
    pub default_sac_code: String,
    pub default_gst_rate_bps: u32,
    pub default_grace_period_days: u32,
    pub default_dunning_max_attempts: u32,
    pub default_require_rbi_pre_debit: bool,
    pub default_pre_debit_lead_hours: i64,
    pub default_auto_debit_afa_limit_minor: Paise,
    pub default_tds_section: String,
    pub default_tds_fy_threshold_minor: Paise,
    pub default_tds_rate_bps: u32,
    pub default_no_pan_tds_rate_bps: u32,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub updated_at_ms: i64,
}

/// 100% database-driven versioned SaaS plan (`-1` quota = unlimited, `>= 0` = exact cap).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformPlanDto {
    pub id: PlatformPlanId,
    pub plan_key: String,
    pub plan_version: i64,
    pub display_name: String,
    pub description: Option<String>,
    pub sort_order: i64,
    pub is_active: bool,
    pub is_public: bool,
    pub is_legacy_only: bool,
    pub billing_interval: BillingInterval,
    pub interval_count: u32,
    pub follow_calendar_months: bool,
    pub anchor_day_policy: AnchorDayPolicy,
    pub custom_anchor_day: Option<u8>,
    pub trial_days: u32,
    pub trial_requires_mandate: bool,
    pub intro_price_minor: Option<Paise>,
    pub intro_cycles: u32,
    pub grace_period_days: Option<u32>,
    pub max_dunning_attempts: Option<u32>,
    pub require_rbi_pre_debit: Option<bool>,
    pub pre_debit_lead_hours: Option<i64>,
    pub auto_debit_afa_limit_minor: Option<Paise>,
    pub default_currency: CurrencyCode,
    pub price_minor: Paise,
    pub prices: BTreeMap<String, PlatformCurrencyPriceEntry>,
    pub sac_code: String,
    pub gst_rate_bps: u32,
    pub tax_inclusive: bool,
    pub platform_fee_mode: PlatformFeeMode,
    pub platform_fee_bps: u32,
    pub platform_fee_flat_minor: Paise,
    pub platform_fee_min_minor: Option<Paise>,
    pub platform_fee_max_minor: Option<Paise>,
    pub platform_fee_tiers_json: String,
    pub max_staff: i64,
    pub max_products: i64,
    pub max_locations: i64,
    pub max_custom_domains: i64,
    pub max_webhooks: i64,
    pub b2_storage_quota_bytes: i64,
    pub max_single_video_bytes: i64,
    pub d1_storage_quota_bytes: i64,
    pub d1_monthly_writes_limit: i64,
    pub ai_monthly_builds_limit: i64,
    pub ai_monthly_tokens_limit: i64,
    pub api_rpm_limit: i64,
    pub api_monthly_requests_limit: i64,
    pub emails_monthly_limit: i64,
    pub feature_flags: BTreeMap<String, bool>,
    pub custom_quotas: BTreeMap<String, i64>,
    pub overage_rates: BTreeMap<String, ResourceOverageRateSpec>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformPlanCouponDto {
    pub id: PlatformCouponId,
    pub code: String,
    pub discount_kind: PlatformCouponDiscountKind,
    pub value: i64,
    pub currency_code: Option<CurrencyCode>,
    pub max_discount_minor: Option<Paise>,
    pub duration_cycles: Option<u32>,
    pub stack_with_intro: bool,
    pub max_redemptions: Option<u32>,
    pub redeemed_count: u32,
    pub eligible_plan_keys: Vec<String>,
    pub partner_id: Option<PlatformPartnerId>,
    pub valid_from_ms: Option<i64>,
    pub valid_until_ms: Option<i64>,
    pub is_active: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformMandateDto {
    pub id: PlatformMandateId,
    pub shop_id: ShopId,
    pub provider_id: String,
    pub mandate_kind: PlatformMandateKind,
    pub status: PlatformMandateStatus,
    pub masked_instrument: String,
    pub currency_code: CurrencyCode,
    pub max_amount_minor: Paise,
    pub total_debited_minor: Paise,
    pub debit_count: u32,
    pub starts_at_ms: i64,
    pub valid_until_ms: Option<i64>,
    pub customer_accepted_at_ms: Option<i64>,
    pub revoked_at_ms: Option<i64>,
    pub revoke_reason: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TenantPlatformSubscriptionDto {
    pub id: PlatformSubscriptionId,
    pub shop_id: ShopId,
    pub plan_id: PlatformPlanId,
    pub plan_key: String,
    pub plan_version: i64,
    pub mandate_id: Option<PlatformMandateId>,
    pub coupon_id: Option<PlatformCouponId>,
    pub remaining_coupon_cycles: u32,
    pub remaining_intro_cycles: u32,
    pub state: PlatformSubscriptionState,
    pub is_grandfathered: bool,
    pub plan_snapshot: PlatformPlanDto,
    pub timezone: String,
    pub timezone_offset_secs: i32,
    pub anchor_day: u8,
    pub anchor_month: u8,
    pub billing_interval: BillingInterval,
    pub interval_count: u32,
    pub follow_calendar_months: bool,
    pub currency_code: CurrencyCode,
    pub contracted_price_minor: Paise,
    pub credit_balance_minor: Paise,
    pub receivable_balance_minor: Paise,
    pub gst_treatment: PlatformGstTreatment,
    pub buyer_country_code: String,
    pub buyer_state_code: String,
    pub buyer_gstin: Option<String>,
    pub tax_inclusive: bool,
    pub b2b_net_terms_days: u32,
    pub started_at_ms: i64,
    pub trial_starts_at_ms: Option<i64>,
    pub trial_ends_at_ms: Option<i64>,
    pub current_period_start_ms: i64,
    pub current_period_end_ms: i64,
    pub next_billing_at_ms: i64,
    pub pre_debit_notify_at_ms: Option<i64>,
    pub grace_ends_at_ms: Option<i64>,
    pub halted_at_ms: Option<i64>,
    pub halt_reason: Option<String>,
    pub dunning_attempt: u32,
    pub max_dunning_attempts: u32,
    pub next_retry_at_ms: Option<i64>,
    pub cancel_at_period_end: bool,
    pub canceled_at_ms: Option<i64>,
    pub cancel_reason: Option<String>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantEntitlementOverridesDto {
    pub shop_id: ShopId,
    pub extra_staff: i64,
    pub extra_products: i64,
    pub extra_locations: i64,
    pub extra_custom_domains: i64,
    pub extra_webhooks: i64,
    pub extra_b2_bytes: i64,
    pub extra_d1_writes: i64,
    pub extra_ai_builds: i64,
    pub extra_ai_tokens: i64,
    pub custom_quotas: BTreeMap<String, i64>,
    pub feature_overrides: BTreeMap<String, bool>,
    pub override_gmv_fee_bps: Option<u32>,
    pub flex_overage_enabled: bool,
    pub flex_overage_cap_minor: Paise,
    pub allow_overage_from_wallet: bool,
    pub no_dunning_followup: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}
