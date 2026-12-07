//! Input command & query structs for `storeos-subscription`.

use crate::models::{MandateKind, MandateUsageMode, PlanItemKind, PlanKind, InvoiceTiming};
use crate::models_ops::{CancelOption, PauseOption, ProrationBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, GstInvoiceId, OrderId, Paise, PaymentId, ProductId, SecretString,
    SubscriptionCycleId, SubscriptionMandateId, SubscriptionPlanId, SubscriptionPlanItemId,
    VariantId,
};
use storeos_mod_common::{AnchorDayPolicy, BillingInterval};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanItemInput {
    pub item_kind: PlanItemKind,
    pub product_id: Option<ProductId>,
    pub variant_id: Option<VariantId>,
    pub title: String,
    pub hsn_sac_code: Option<String>,
    pub unit_amount_minor: Paise,
    pub default_qty: u32,
    pub is_qty_mutable: bool,
    pub min_qty: u32,
    pub max_qty: u32,
    pub gst_rate_bps: u32,
    pub sort_order: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePlanInput {
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub plan_kind: Option<PlanKind>,
    pub is_public: Option<bool>,
    pub billing_interval: BillingInterval,
    pub interval_count: u32,
    pub follow_calendar_months: bool,
    pub anchor_day_policy: Option<AnchorDayPolicy>,
    pub custom_anchor_day: Option<u8>,
    pub invoice_timing: Option<InvoiceTiming>,
    pub days_before_start: Option<u32>,
    pub is_prepaid: Option<bool>,
    pub currency_code: CurrencyCode,
    pub base_amount_minor: Paise,
    pub setup_fee_minor: Option<Paise>,
    pub trial_days: Option<u32>,
    pub trial_requires_mandate: Option<bool>,
    pub subscribe_discount_bps: Option<u32>,
    pub min_cycles: Option<u32>,
    pub max_cycles: Option<u32>,
    pub primary_product_id: Option<ProductId>,
    pub primary_variant_id: Option<VariantId>,
    pub hsn_sac_code: Option<String>,
    pub gst_rate_bps: Option<u32>,
    pub tax_inclusive: Option<bool>,
    pub max_dunning_attempts: Option<u32>,
    pub grace_period_days: Option<u32>,
    pub days_until_due: Option<u32>,
    pub cancel_after_grace: Option<bool>,
    pub late_fee_bps: Option<u32>,
    pub require_rbi_pre_debit_notice: Option<bool>,
    pub pre_debit_lead_hours: Option<i64>,
    pub auto_debit_afa_limit_minor: Option<Paise>,
    pub max_late_catchup_cycles: Option<u32>,
    pub pause_max_days: Option<u32>,
    pub allow_buyer_pause: Option<bool>,
    pub allow_buyer_skip: Option<bool>,
    pub allow_buyer_plan_switch: Option<bool>,
    #[serde(default)]
    pub items: Vec<PlanItemInput>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdatePlanInput {
    pub expected_version: i64,
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub is_active: Option<bool>,
    pub is_public: Option<bool>,
    pub base_amount_minor: Option<Paise>,
    pub subscribe_discount_bps: Option<u32>,
    pub max_dunning_attempts: Option<u32>,
    pub grace_period_days: Option<u32>,
    pub require_rbi_pre_debit_notice: Option<bool>,
    pub pre_debit_lead_hours: Option<i64>,
    pub auto_debit_afa_limit_minor: Option<Paise>,
    pub allow_buyer_pause: Option<bool>,
    pub allow_buyer_skip: Option<bool>,
    pub allow_buyer_plan_switch: Option<bool>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SubscriptionPlanFilter {
    pub active_only: Option<bool>,
    pub plan_kind: Option<PlanKind>,
    pub take: Option<u32>,
    pub skip: u64,
}

#[derive(Clone, Debug)]
pub struct RegisterMandateInput {
    pub customer_id: CustomerId,
    pub provider_id: String,
    pub mandate_kind: MandateKind,
    pub usage_mode: MandateUsageMode,
    pub provider_mandate_ref: String,
    pub provider_mandate_token: SecretString,
    pub provider_customer_id: Option<SecretString>,
    pub masked_instrument: String,
    pub currency_code: CurrencyCode,
    pub max_amount_minor: Paise,
    pub frequency_hint: Option<String>,
    pub valid_until_ms: Option<i64>,
    pub customer_ip: Option<String>,
    pub activate_immediately: bool,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubscriptionItemQtyInput {
    pub plan_item_id: Option<SubscriptionPlanItemId>,
    pub item_kind: Option<PlanItemKind>,
    pub product_id: Option<ProductId>,
    pub variant_id: Option<VariantId>,
    pub title: Option<String>,
    pub hsn_sac_code: Option<String>,
    pub qty: u32,
    pub unit_amount_minor: Option<Paise>,
    pub gst_rate_bps: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubscribeCustomerInput {
    pub customer_id: Option<CustomerId>,
    pub plan_id: SubscriptionPlanId,
    pub mandate_id: Option<SubscriptionMandateId>,
    pub merchant_reference_id: Option<String>,
    pub qty: u32,
    #[serde(default)]
    pub items: Vec<SubscriptionItemQtyInput>,
    pub initial_payment_id: Option<PaymentId>,
    pub provider_payment_ref: Option<String>,
    pub timezone_override: Option<String>,
    pub timezone_offset_secs_override: Option<i32>,
    pub seller_state_code: Option<String>,
    pub buyer_state_code: Option<String>,
    pub buyer_gstin: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct ConfirmInitialCheckoutInput {
    pub expected_version: i64,
    pub portal_client_secret: Option<SecretString>,
    pub mandate_id: Option<SubscriptionMandateId>,
    pub payment_id: Option<PaymentId>,
    pub provider_payment_ref: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateSubscriptionItemsInput {
    pub expected_version: i64,
    pub items: Vec<SubscriptionItemQtyInput>,
    pub proration_behavior: ProrationBehavior,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwitchPlanInput {
    pub expected_version: i64,
    pub target_plan_id: SubscriptionPlanId,
    pub new_qty: Option<u32>,
    pub proration_behavior: ProrationBehavior,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EstimatePlanSwitchInput {
    pub target_plan_id: SubscriptionPlanId,
    pub new_qty: Option<u32>,
    pub proration_behavior: ProrationBehavior,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PauseSubscriptionInput {
    pub expected_version: i64,
    pub pause_option: PauseOption,
    pub pause_at_ms: Option<i64>,
    pub auto_resume_at_ms: Option<i64>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CancelSubscriptionInput {
    pub expected_version: i64,
    pub cancel_option: CancelOption,
    pub cancel_at_ms: Option<i64>,
    pub reason: Option<String>,
    pub force_merchant_override: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordRenewalOutcomeInput {
    pub cycle_id: SubscriptionCycleId,
    pub expected_subscription_version: i64,
    pub expected_cycle_version: i64,
    pub charge_succeeded: bool,
    pub amount_paid_minor: Option<Paise>,
    pub payment_id: Option<PaymentId>,
    pub provider_payment_ref: Option<String>,
    pub external_invoice_id: Option<String>,
    pub order_id: Option<OrderId>,
    pub gst_invoice_id: Option<GstInvoiceId>,
    pub failure_code: Option<String>,
    pub failure_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttachOrderAndGstInput {
    pub cycle_id: SubscriptionCycleId,
    pub expected_cycle_version: i64,
    pub order_id: OrderId,
    pub gst_invoice_id: Option<GstInvoiceId>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SubscriptionFilter {
    pub customer_id: Option<CustomerId>,
    pub plan_id: Option<SubscriptionPlanId>,
    pub status: Option<String>,
    pub take: Option<u32>,
    pub skip: u64,
}

#[derive(Clone, Debug)]
pub struct SubscriptionWebhookInput<'a> {
    pub provider_id: &'a str,
    pub signature_header: &'a str,
    pub timestamp_secs: Option<i64>,
    pub raw_body: &'a [u8],
    pub webhook_secret: &'a SecretString,
    pub max_skew_secs: i64,
    pub now_ms: i64,
}
