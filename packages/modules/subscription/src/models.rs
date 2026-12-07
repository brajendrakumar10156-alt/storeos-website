//! Primary domain DTOs & Crypto Keys for `storeos-subscription`:
//! Plans, Plan Items, Sealed Mandates, Subscriptions, and Subscription Items.

pub use crate::models_enums::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, Paise, ProductId, SecretString, ShopId, SubscriptionId,
    SubscriptionItemId, SubscriptionMandateId, SubscriptionPlanId, SubscriptionPlanItemId,
    VariantId,
};
use storeos_mod_common::{AnchorDayPolicy, BillingInterval};

pub const DEFAULT_RBI_AFA_LIMIT_MINOR: i64 = 1_500_000;
pub const DEFAULT_PRE_DEBIT_LEAD_HOURS: i64 = 26;
pub const MIN_RBI_PRE_DEBIT_LEAD_HOURS: i64 = 24;
pub const PORTAL_SECRET_TTL_MS: i64 = 15 * 60 * 1_000;

/// Tenant/platform keys passed cleanly by callers so plaintext mandate tokens & portal
/// secrets never sit in unencrypted SQLite columns or DTOs.
#[derive(Clone, Debug)]
pub struct SubscriptionCryptoKeys {
    pub master_seal_key: SecretString,
    pub hmac_index_key: SecretString,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionPlanDto {
    pub id: SubscriptionPlanId,
    pub shop_id: ShopId,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub plan_kind: PlanKind,
    pub is_active: bool,
    pub is_public: bool,
    pub billing_interval: BillingInterval,
    pub interval_count: u32,
    pub follow_calendar_months: bool,
    pub anchor_day_policy: AnchorDayPolicy,
    pub custom_anchor_day: Option<u8>,
    pub invoice_timing: InvoiceTiming,
    pub days_before_start: u32,
    pub is_prepaid: bool,
    pub currency_code: CurrencyCode,
    pub base_amount_minor: Paise,
    pub setup_fee_minor: Paise,
    pub trial_days: u32,
    pub trial_requires_mandate: bool,
    pub subscribe_discount_bps: u32,
    pub min_cycles: u32,
    pub max_cycles: Option<u32>,
    pub primary_product_id: Option<ProductId>,
    pub primary_variant_id: Option<VariantId>,
    pub hsn_sac_code: String,
    pub is_service: bool,
    pub gst_rate_bps: u32,
    pub tax_inclusive: bool,
    pub max_dunning_attempts: u32,
    pub grace_period_days: u32,
    pub days_until_due: u32,
    pub cancel_after_grace: bool,
    pub late_fee_bps: u32,
    pub require_rbi_pre_debit_notice: bool,
    pub pre_debit_lead_hours: i64,
    pub auto_debit_afa_limit_minor: Paise,
    pub max_late_catchup_cycles: u32,
    pub pause_max_days: u32,
    pub allow_buyer_pause: bool,
    pub allow_buyer_skip: bool,
    pub allow_buyer_plan_switch: bool,
    pub items: Vec<SubscriptionPlanItemDto>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionPlanItemDto {
    pub id: SubscriptionPlanItemId,
    pub shop_id: ShopId,
    pub plan_id: SubscriptionPlanId,
    pub item_kind: PlanItemKind,
    pub product_id: Option<ProductId>,
    pub variant_id: Option<VariantId>,
    pub title: String,
    pub hsn_sac_code: String,
    pub is_service: bool,
    pub unit_amount_minor: Paise,
    pub default_qty: u32,
    pub is_qty_mutable: bool,
    pub min_qty: u32,
    pub max_qty: u32,
    pub gst_rate_bps: u32,
    pub sort_order: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionMandateDto {
    pub id: SubscriptionMandateId,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub provider_id: String,
    pub mandate_kind: MandateKind,
    pub usage_mode: MandateUsageMode,
    pub status: MandateStatus,
    pub masked_instrument: String,
    pub currency_code: CurrencyCode,
    pub max_amount_minor: Paise,
    pub total_debited_minor: Paise,
    pub debit_count: u32,
    pub frequency_hint: String,
    pub starts_at_ms: i64,
    pub valid_until_ms: Option<i64>,
    pub customer_accepted_at_ms: Option<i64>,
    pub revoked_at_ms: Option<i64>,
    pub revoke_reason: Option<String>,
    pub last_debited_at_ms: Option<i64>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomerSubscriptionDto {
    pub id: SubscriptionId,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub plan_id: SubscriptionPlanId,
    pub mandate_id: Option<SubscriptionMandateId>,
    pub merchant_reference_id: Option<String>,
    pub status: SubscriptionStatus,
    pub timezone: String,
    pub timezone_offset_secs: i32,
    pub anchor_day: u8,
    pub anchor_month: u8,
    pub started_at_ms: i64,
    pub trial_starts_at_ms: Option<i64>,
    pub trial_ends_at_ms: Option<i64>,
    pub current_period_start_ms: i64,
    pub current_period_end_ms: i64,
    pub next_billing_at_ms: i64,
    pub pre_debit_notify_at_ms: Option<i64>,
    pub last_billed_at_ms: Option<i64>,
    pub pause_scheduled_at_ms: Option<i64>,
    pub paused_at_ms: Option<i64>,
    pub pause_expires_at_ms: Option<i64>,
    pub cancel_at_period_end: bool,
    pub cancel_scheduled_at_ms: Option<i64>,
    pub canceled_at_ms: Option<i64>,
    pub cancel_reason: Option<String>,
    pub completed_cycles: u32,
    pub skipped_cycles: u32,
    pub currency_code: CurrencyCode,
    pub recurring_subtotal_minor: Paise,
    pub discount_bps: u32,
    pub discount_minor: Paise,
    pub credit_balance_minor: Paise,
    pub tax_inclusive: bool,
    pub seller_state_code: String,
    pub buyer_state_code: String,
    pub buyer_gstin: Option<String>,
    pub dunning_attempt: u32,
    pub max_dunning_attempts: u32,
    pub past_due_since_ms: Option<i64>,
    pub grace_ends_at_ms: Option<i64>,
    pub next_retry_at_ms: Option<i64>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub items: Vec<SubscriptionItemDto>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionItemDto {
    pub id: SubscriptionItemId,
    pub shop_id: ShopId,
    pub subscription_id: SubscriptionId,
    pub plan_item_id: Option<SubscriptionPlanItemId>,
    pub item_kind: PlanItemKind,
    pub product_id: Option<ProductId>,
    pub variant_id: Option<VariantId>,
    pub title: String,
    pub hsn_sac_code: String,
    pub is_service: bool,
    pub qty: u32,
    pub unit_amount_minor: Paise,
    pub gst_rate_bps: u32,
    pub is_active: bool,
}
