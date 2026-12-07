//! Operational DTOs for `storeos-subscription`:
//! Cycles, GST Invoices, Events, Estimates, 12-Month Heatmap, Sweep Reports & Webhook Outcomes.

use crate::models::{CustomerSubscriptionDto, CycleKind, CycleStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CurrencyCode, EngineError, GstInvoiceId, OrderId, Paise, PaymentCollectionId, PaymentId,
    PaymentSessionId, ShopId, SubscriptionCycleId, SubscriptionEventId, SubscriptionId,
    SubscriptionInvoiceId, SubscriptionMandateId, SubscriptionPlanId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChargeMode {
    MitAutopay,
    CitCheckout,
    InvoiceOnly,
    FreeTrial,
    CreditSettled,
}

impl ChargeMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MitAutopay => "MIT_AUTOPAY",
            Self::CitCheckout => "CIT_CHECKOUT",
            Self::InvoiceOnly => "INVOICE_ONLY",
            Self::FreeTrial => "FREE_TRIAL",
            Self::CreditSettled => "CREDIT_SETTLED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MIT_AUTOPAY" => Ok(Self::MitAutopay),
            "CIT_CHECKOUT" => Ok(Self::CitCheckout),
            "INVOICE_ONLY" => Ok(Self::InvoiceOnly),
            "FREE_TRIAL" => Ok(Self::FreeTrial),
            "CREDIT_SETTLED" => Ok(Self::CreditSettled),
            other => Err(EngineError::Validation {
                code: "INVALID_CHARGE_MODE",
                message: format!("Unknown charge_mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SubscriptionInvoiceStatus {
    Draft,
    Issued,
    Paid,
    PartiallyPaid,
    PastDue,
    Void,
    Credited,
}

impl SubscriptionInvoiceStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Issued => "ISSUED",
            Self::Paid => "PAID",
            Self::PartiallyPaid => "PARTIALLY_PAID",
            Self::PastDue => "PAST_DUE",
            Self::Void => "VOID",
            Self::Credited => "CREDITED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "DRAFT" => Ok(Self::Draft),
            "ISSUED" => Ok(Self::Issued),
            "PAID" => Ok(Self::Paid),
            "PARTIALLY_PAID" => Ok(Self::PartiallyPaid),
            "PAST_DUE" => Ok(Self::PastDue),
            "VOID" => Ok(Self::Void),
            "CREDITED" => Ok(Self::Credited),
            other => Err(EngineError::Validation {
                code: "INVALID_SUB_INVOICE_STATUS",
                message: format!("Unknown subscription invoice status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProrationBehavior {
    #[default]
    ImmediateChargeOrCredit,
    NextCycle,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PauseOption {
    #[default]
    Immediately,
    EndOfTerm,
    SpecificDate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CancelOption {
    Immediately,
    #[default]
    EndOfTerm,
    SpecificDate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionCycleDto {
    pub id: SubscriptionCycleId,
    pub shop_id: ShopId,
    pub subscription_id: SubscriptionId,
    pub cycle_number: i64,
    pub cycle_kind: CycleKind,
    pub idempotency_key: String,
    pub status: CycleStatus,
    pub period_start_ms: i64,
    pub period_end_ms: i64,
    pub due_at_ms: i64,
    pub pre_debit_notified_at_ms: Option<i64>,
    pub pre_debit_notification_id: Option<String>,
    pub charge_mode: ChargeMode,
    pub fallback_cit_reason: Option<String>,
    pub currency_code: CurrencyCode,
    pub subtotal_minor: Paise,
    pub discount_minor: Paise,
    pub proration_credit_applied_minor: Paise,
    pub late_fee_minor: Paise,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub cess_minor: Paise,
    pub round_off_minor: i64,
    pub total_due_minor: Paise,
    pub amount_paid_minor: Paise,
    pub credit_generated_minor: Paise,
    pub payment_collection_id: Option<PaymentCollectionId>,
    pub payment_session_id: Option<PaymentSessionId>,
    pub payment_id: Option<PaymentId>,
    pub provider_payment_ref: Option<String>,
    pub external_invoice_id: Option<String>,
    pub order_id: Option<OrderId>,
    pub gst_invoice_id: Option<GstInvoiceId>,
    pub attempt_count: u32,
    pub next_retry_at_ms: Option<i64>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub paid_at_ms: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionInvoiceLineSnapshot {
    pub title: String,
    pub hsn_sac_code: String,
    pub is_service: bool,
    pub qty: u32,
    pub unit_amount_minor: i64,
    pub discount_minor: i64,
    pub taxable_minor: i64,
    pub gst_rate_bps: u32,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
    pub round_off_minor: i64,
    pub total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HsnInvoiceSummaryEntry {
    pub hsn_sac_code: String,
    pub is_service: bool,
    pub gst_rate_bps: u32,
    pub taxable_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub total_tax_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionInvoiceDto {
    pub id: SubscriptionInvoiceId,
    pub shop_id: ShopId,
    pub subscription_id: SubscriptionId,
    pub cycle_id: SubscriptionCycleId,
    pub invoice_number: String,
    pub status: SubscriptionInvoiceStatus,
    pub issued_at_ms: i64,
    pub due_at_ms: i64,
    pub paid_at_ms: Option<i64>,
    pub currency_code: CurrencyCode,
    pub supply_type: String,
    pub seller_state_code: String,
    pub buyer_state_code: String,
    pub seller_gstin: Option<String>,
    pub buyer_gstin: Option<String>,
    pub lines: Vec<SubscriptionInvoiceLineSnapshot>,
    pub hsn_summary: Vec<HsnInvoiceSummaryEntry>,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub cess_minor: Paise,
    pub round_off_minor: i64,
    pub late_fee_minor: Paise,
    pub total_minor: Paise,
    pub outstanding_minor: Paise,
    pub credit_note_total_minor: Paise,
    pub order_id: Option<OrderId>,
    pub gst_invoice_id: Option<GstInvoiceId>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionEventDto {
    pub id: SubscriptionEventId,
    pub shop_id: ShopId,
    pub subscription_id: SubscriptionId,
    pub cycle_id: Option<SubscriptionCycleId>,
    pub event_kind: String,
    pub actor_label: String,
    pub summary: String,
    pub payload: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionEstimateDto {
    pub plan_id: SubscriptionPlanId,
    pub currency_code: CurrencyCode,
    pub recurring_subtotal_minor: Paise,
    pub discount_minor: Paise,
    pub unused_old_credit_minor: Paise,
    pub remaining_new_cost_minor: Paise,
    pub proration_delta_minor: i64,
    pub credit_generated_minor: Paise,
    pub credit_applied_minor: Paise,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub round_off_minor: i64,
    pub immediate_payable_minor: Paise,
    pub next_cycle_estimated_minor: Paise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatmapStatus {
    Paid,
    Overdue,
    Unpaid,
    Credited,
    Planned,
    Paused,
    CancelScheduled,
    Trial,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingHeatmapCellDto {
    pub cycle_index: i64,
    pub period_start_ms: i64,
    pub period_end_ms: i64,
    pub due_at_ms: i64,
    pub pre_debit_notify_at_ms: Option<i64>,
    pub invoice_number: Option<String>,
    pub estimated_total_minor: Paise,
    pub status: HeatmapStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepReportDto {
    pub pre_debit_notified_count: u32,
    pub scheduled_stopped_or_paused_count: u32,
    pub mit_ready_cycles: Vec<SubscriptionCycleId>,
    pub cit_fallback_cycles: Vec<SubscriptionCycleId>,
    pub credit_settled_cycles: Vec<SubscriptionCycleId>,
    pub completed_term_count: u32,
    pub expired_or_unpaid_count: u32,
    pub pause_resumed_count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubscribeOutcome {
    pub subscription: CustomerSubscriptionDto,
    pub initial_cycle: Option<SubscriptionCycleDto>,
    pub initial_invoice: Option<SubscriptionInvoiceDto>,
    pub portal_client_secret: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookProcessOutcome {
    pub provider_id: String,
    pub external_event_id: String,
    pub event_kind: String,
    pub deduplicated_noop: bool,
    pub subscription_id: Option<SubscriptionId>,
    pub cycle_id: Option<SubscriptionCycleId>,
    pub mandate_id: Option<SubscriptionMandateId>,
}
