//! Service input & filter structs for `storeos-platform-billing`.

use crate::models::{
    PlatformCouponDiscountKind, PlatformCurrencyPriceEntry, PlatformFeeMode, PlatformFeeScope,
    PlatformGstTreatment, PlatformMandateKind, PlatformPartnerKind, PlatformPayoutStatus,
    ResourceOverageRateSpec,
};
use crate::models_ledger::PlatformFeeTierSlab;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use storeos_kernel::types::{
    CurrencyCode, Paise, PlatformInvoiceId, PlatformMandateId, PlatformPartnerId,
    PlatformPayoutBatchId, ShopId,
};
use storeos_mod_common::{AnchorDayPolicy, BillingInterval};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpsertGlobalControlsInput {
    pub self_signup_enabled: Option<bool>,
    pub turnstile_required_on_signup: Option<bool>,
    pub allow_new_free_trials: Option<bool>,
    pub allow_ai_generation: Option<bool>,
    pub allow_custom_domains: Option<bool>,
    pub maintenance_mode: Option<bool>,
    pub usd_inr_effective_rate_bps: Option<u32>,
    pub seller_legal_name: Option<String>,
    pub seller_gstin: Option<Option<String>>,
    pub seller_state_code: Option<String>,
    pub seller_lut_number: Option<Option<String>>,
    pub seller_lut_valid_from_ms: Option<Option<i64>>,
    pub seller_lut_valid_until_ms: Option<Option<i64>>,
    pub default_sac_code: Option<String>,
    pub default_gst_rate_bps: Option<u32>,
    pub default_grace_period_days: Option<u32>,
    pub default_dunning_max_attempts: Option<u32>,
    pub default_require_rbi_pre_debit: Option<bool>,
    pub default_pre_debit_lead_hours: Option<i64>,
    pub default_auto_debit_afa_limit_minor: Option<Paise>,
    pub default_tds_section: Option<String>,
    pub default_tds_fy_threshold_minor: Option<Paise>,
    pub default_tds_rate_bps: Option<u32>,
    pub default_no_pan_tds_rate_bps: Option<u32>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePlatformPlanInput {
    pub plan_key: String,
    pub display_name: String,
    pub description: Option<String>,
    pub sort_order: Option<i64>,
    pub is_active: Option<bool>,
    pub is_public: Option<bool>,
    pub is_legacy_only: Option<bool>,
    pub billing_interval: BillingInterval,
    pub interval_count: u32,
    #[serde(default)]
    pub follow_calendar_months: bool,
    pub anchor_day_policy: Option<AnchorDayPolicy>,
    pub custom_anchor_day: Option<u8>,
    pub trial_days: Option<u32>,
    #[serde(default)]
    pub trial_requires_mandate: bool,
    pub intro_price_minor: Option<Paise>,
    pub intro_cycles: Option<u32>,
    pub grace_period_days: Option<u32>,
    pub max_dunning_attempts: Option<u32>,
    pub require_rbi_pre_debit: Option<bool>,
    pub pre_debit_lead_hours: Option<i64>,
    pub auto_debit_afa_limit_minor: Option<Paise>,
    pub default_currency: CurrencyCode,
    pub price_minor: Paise,
    #[serde(default)]
    pub prices: BTreeMap<String, PlatformCurrencyPriceEntry>,
    pub sac_code: Option<String>,
    pub gst_rate_bps: Option<u32>,
    pub tax_inclusive: Option<bool>,
    pub platform_fee_mode: Option<PlatformFeeMode>,
    pub platform_fee_bps: Option<u32>,
    pub platform_fee_flat_minor: Option<Paise>,
    pub platform_fee_min_minor: Option<Paise>,
    pub platform_fee_max_minor: Option<Paise>,
    #[serde(default)]
    pub platform_fee_tiers: Vec<PlatformFeeTierSlab>,
    pub max_staff: Option<i64>,
    pub max_products: Option<i64>,
    pub max_locations: Option<i64>,
    pub max_custom_domains: Option<i64>,
    pub max_webhooks: Option<i64>,
    pub b2_storage_quota_bytes: Option<i64>,
    pub max_single_video_bytes: Option<i64>,
    pub d1_storage_quota_bytes: Option<i64>,
    pub d1_monthly_writes_limit: Option<i64>,
    pub ai_monthly_builds_limit: Option<i64>,
    pub ai_monthly_tokens_limit: Option<i64>,
    pub api_rpm_limit: Option<i64>,
    pub api_monthly_requests_limit: Option<i64>,
    pub emails_monthly_limit: Option<i64>,
    #[serde(default)]
    pub feature_flags: BTreeMap<String, bool>,
    #[serde(default)]
    pub custom_quotas: BTreeMap<String, i64>,
    #[serde(default)]
    pub overage_rates: BTreeMap<String, ResourceOverageRateSpec>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdatePlatformPlanInput {
    pub plan_key: String,
    pub display_name: Option<String>,
    pub description: Option<Option<String>>,
    pub sort_order: Option<i64>,
    pub is_active: Option<bool>,
    pub is_public: Option<bool>,
    pub is_legacy_only: Option<bool>,
    pub bump_version: bool,
    pub price_minor: Option<Paise>,
    pub prices: Option<BTreeMap<String, PlatformCurrencyPriceEntry>>,
    pub max_staff: Option<i64>,
    pub max_products: Option<i64>,
    pub max_custom_domains: Option<i64>,
    pub ai_monthly_builds_limit: Option<i64>,
    pub ai_monthly_tokens_limit: Option<i64>,
    pub custom_quotas: Option<BTreeMap<String, i64>>,
    pub feature_flags: Option<BTreeMap<String, bool>>,
    pub overage_rates: Option<BTreeMap<String, ResourceOverageRateSpec>>,
    pub platform_fee_bps: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePlatformCouponInput {
    pub code: String,
    pub discount_kind: PlatformCouponDiscountKind,
    pub value: i64,
    pub currency_code: Option<CurrencyCode>,
    pub max_discount_minor: Option<Paise>,
    pub duration_cycles: Option<u32>,
    #[serde(default)]
    pub stack_with_intro: bool,
    pub max_redemptions: Option<u32>,
    #[serde(default)]
    pub eligible_plan_keys: Vec<String>,
    pub partner_id: Option<PlatformPartnerId>,
    pub valid_from_ms: Option<i64>,
    pub valid_until_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterPlatformMandateInput {
    pub shop_id: ShopId,
    pub provider_id: String,
    pub mandate_kind: PlatformMandateKind,
    pub raw_mandate_ref: String,
    pub raw_mandate_token: String,
    pub raw_provider_customer_id: Option<String>,
    pub masked_instrument: String,
    pub currency_code: CurrencyCode,
    pub max_amount_minor: Paise,
    pub valid_until_ms: Option<i64>,
    pub activate_immediately: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartTenantSubscriptionInput {
    pub shop_id: ShopId,
    pub plan_key: String,
    pub plan_version: Option<i64>,
    pub currency_code: Option<CurrencyCode>,
    pub override_contracted_price_minor: Option<Paise>,
    pub is_grandfathered: Option<bool>,
    pub mandate_id: Option<PlatformMandateId>,
    pub coupon_code: Option<String>,
    pub gst_treatment: Option<PlatformGstTreatment>,
    pub buyer_country_code: Option<String>,
    pub buyer_state_code: Option<String>,
    pub buyer_gstin: Option<String>,
    pub b2b_net_terms_days: Option<u32>,
    pub timezone: Option<String>,
    pub timezone_offset_secs: Option<i32>,
    pub anchor_day_policy: Option<AnchorDayPolicy>,
    pub custom_anchor_day: Option<u8>,
    pub follow_calendar_months: Option<bool>,
    pub domain_binding_host: Option<String>,
    pub verify_store_exists: bool,
    pub idempotency_key: String,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwitchTenantPlanInput {
    pub shop_id: ShopId,
    pub expected_version: i64,
    pub target_plan_key: String,
    pub target_plan_version: Option<i64>,
    pub override_price_minor: Option<Paise>,
    pub switch_at_ms: i64,
    pub allow_over_limit_downgrade: bool,
    pub immediate_charge_settled: bool,
    pub payment_ref: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateEntitlementOverridesInput {
    pub shop_id: ShopId,
    pub extra_staff: Option<i64>,
    pub extra_products: Option<i64>,
    pub extra_locations: Option<i64>,
    pub extra_custom_domains: Option<i64>,
    pub extra_webhooks: Option<i64>,
    pub extra_b2_bytes: Option<i64>,
    pub extra_d1_writes: Option<i64>,
    pub extra_ai_builds: Option<i64>,
    pub extra_ai_tokens: Option<i64>,
    pub custom_quotas: Option<BTreeMap<String, i64>>,
    pub feature_overrides: Option<BTreeMap<String, bool>>,
    pub override_gmv_fee_bps: Option<Option<u32>>,
    pub flex_overage_enabled: Option<bool>,
    pub flex_overage_cap_minor: Option<Paise>,
    pub allow_overage_from_wallet: Option<bool>,
    pub no_dunning_followup: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TopupUsageWalletInput {
    pub shop_id: ShopId,
    pub amount_minor: Paise,
    pub currency_code: CurrencyCode,
    pub tax_inclusive: Option<bool>,
    pub idempotency_key: String,
    pub payment_ref: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConsumeQuotaInput {
    pub shop_id: ShopId,
    pub resource_key: String,
    pub units: i64,
    pub idempotency_key: String,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssueCreditNoteInput {
    pub shop_id: ShopId,
    pub original_invoice_id: PlatformInvoiceId,
    pub adjustment_kind: String,
    pub taxable_credit_minor: Paise,
    pub reason: String,
    pub refund_mode: Option<String>,
    pub provider_refund_ref: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterPlatformPartnerInput {
    pub shop_id: Option<ShopId>,
    pub partner_kind: PlatformPartnerKind,
    pub slug: String,
    pub legal_name: String,
    pub default_share_bps: u32,
    pub min_payout_minor: Option<Paise>,
    pub tds_section: Option<String>,
    pub tds_rate_bps: Option<u32>,
    pub no_pan_tds_rate_bps: Option<u32>,
    pub pan_number: Option<String>,
    pub raw_payout_account: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPlatformFeeRuleInput {
    pub scope_kind: PlatformFeeScope,
    pub shop_id: Option<ShopId>,
    pub plan_key: Option<String>,
    pub gateway_id: Option<String>,
    pub priority: i64,
    pub fee_mode: PlatformFeeMode,
    pub fee_bps: u32,
    pub flat_minor: Paise,
    pub min_fee_minor: Option<Paise>,
    pub max_fee_minor: Option<Paise>,
    #[serde(default)]
    pub tiers: Vec<PlatformFeeTierSlab>,
    pub currency_code: CurrencyCode,
    pub basis_include_tax: bool,
    pub basis_include_shipping: bool,
    pub promo_bearer: Option<String>,
    pub fee_gst_rate_bps: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordOrderFeeInput {
    pub shop_id: ShopId,
    pub order_id: String,
    pub gateway_id: Option<String>,
    pub partner_id: Option<PlatformPartnerId>,
    pub entry_kind: Option<String>,
    pub currency_code: CurrencyCode,
    pub item_subtotal_minor: Paise,
    pub tax_minor: Paise,
    pub shipping_minor: Paise,
    pub platform_promo_discount_minor: Paise,
    pub qty: i64,
    pub fx_rate_bps: Option<u32>,
    pub partner_share_bps_override: Option<u32>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReverseOrderFeeInput {
    pub shop_id: ShopId,
    pub order_id: String,
    pub refund_id: String,
    pub refund_amount_minor: Paise,
    pub order_gross_minor: Paise,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterLdcInput {
    pub partner_id: PlatformPartnerId,
    pub fy_label: String,
    pub certificate_no: String,
    pub tds_section: String,
    pub concessional_rate_bps: u32,
    pub limit_minor: Paise,
    pub valid_from_ms: i64,
    pub valid_until_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePayoutBatchInput {
    pub partner_id: PlatformPartnerId,
    pub currency_code: CurrencyCode,
    pub fy_cumulative_paid_before_minor: Paise,
    pub apply_min_threshold: bool,
    pub deduct_fee_tax: bool,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordPayoutOutcomeInput {
    pub batch_id: PlatformPayoutBatchId,
    pub expected_version: i64,
    pub outcome: PlatformPayoutStatus,
    pub provider_payout_ref: Option<String>,
    pub utr_reference: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordRenewalOutcomeInput {
    pub cycle_id: storeos_kernel::types::PlatformCycleId,
    pub expected_subscription_version: i64,
    pub expected_cycle_version: i64,
    pub charge_succeeded: bool,
    pub amount_paid_minor: Option<Paise>,
    pub provider_payment_ref: Option<String>,
    pub failure_code: Option<String>,
}
