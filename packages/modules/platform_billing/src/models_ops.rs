//! Operational DTOs for Usage Wallets, Quotas, Cycles, GST Invoices,
//! Credit Notes, Sweeps & Unit Economics (`storeos-platform-billing`).

use crate::models::{
    PlatformChargeMode, PlatformCycleKind, PlatformCycleStatus, PlatformGstTreatment,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use storeos_kernel::types::{
    CurrencyCode, Paise, PlatformCreditNoteId, PlatformCycleId, PlatformEventId,
    PlatformInvoiceId, PlatformSubscriptionId, PlatformUsageWalletId, ShopId,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformUsageWalletDto {
    pub id: PlatformUsageWalletId,
    pub shop_id: ShopId,
    pub currency_code: CurrencyCode,
    pub balance_minor: Paise,
    pub reserved_minor: Paise,
    pub current_period_overage_minor: Paise,
    pub low_balance_threshold_minor: Paise,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformWalletEntryDto {
    pub id: String,
    pub shop_id: ShopId,
    pub wallet_id: PlatformUsageWalletId,
    pub entry_kind: String,
    pub idempotency_key: String,
    pub resource_key: Option<String>,
    pub units_delta: i64,
    pub amount_minor: i64,
    pub balance_after_minor: Paise,
    pub reference_id: Option<String>,
    pub note: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QuotaDecision {
    Allowed {
        resource_key: String,
        period_key: String,
        limit: i64,
        used: i64,
        remaining: i64,
        reset_at_ms: i64,
    },
    AllowedFromOverageWallet {
        resource_key: String,
        period_key: String,
        charged_minor: Paise,
        billing_source: String,
        remaining_wallet_minor: Paise,
        reset_at_ms: i64,
    },
    Denied {
        resource_key: String,
        period_key: String,
        limit: i64,
        used: i64,
        reset_at_ms: i64,
        retry_after_secs: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceUsageItemDto {
    pub resource_key: String,
    pub period_key: String,
    pub limit: i64,
    pub used: i64,
    pub billed_overage_units: i64,
    pub remaining: i64,
    pub reset_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformUsageSummaryDto {
    pub shop_id: ShopId,
    pub wallet: Option<PlatformUsageWalletDto>,
    pub items: Vec<ResourceUsageItemDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCycleDto {
    pub id: PlatformCycleId,
    pub shop_id: ShopId,
    pub subscription_id: PlatformSubscriptionId,
    pub cycle_number: i64,
    pub cycle_kind: PlatformCycleKind,
    pub idempotency_key: String,
    pub status: PlatformCycleStatus,
    pub period_start_ms: i64,
    pub period_end_ms: i64,
    pub due_at_ms: i64,
    pub pre_debit_notified_at_ms: Option<i64>,
    pub charge_mode: PlatformChargeMode,
    pub fallback_cit_reason: Option<String>,
    pub currency_code: CurrencyCode,
    pub base_minor: Paise,
    pub overage_minor: Paise,
    pub receivable_collected_minor: Paise,
    pub discount_minor: Paise,
    pub proration_credit_applied_minor: Paise,
    pub late_fee_minor: Paise,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub round_off_minor: i64,
    pub total_due_minor: Paise,
    pub amount_paid_minor: Paise,
    pub credit_generated_minor: Paise,
    pub payment_collection_id: Option<String>,
    pub provider_payment_ref: Option<String>,
    pub attempt_count: u32,
    pub next_retry_at_ms: Option<i64>,
    pub last_error_code: Option<String>,
    pub paid_at_ms: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformInvoiceLineSnapshot {
    pub line_no: usize,
    pub description: String,
    pub sac_code: String,
    pub qty: i64,
    pub unit_minor: i64,
    pub discount_minor: i64,
    pub taxable_minor: i64,
    pub gst_rate_bps: u32,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub line_total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformInvoiceDto {
    pub id: PlatformInvoiceId,
    pub shop_id: ShopId,
    pub subscription_id: Option<PlatformSubscriptionId>,
    pub cycle_id: Option<PlatformCycleId>,
    pub wallet_entry_id: Option<String>,
    pub invoice_number: String,
    pub doc_kind: String,
    pub sac_code: String,
    pub gst_treatment: PlatformGstTreatment,
    pub supply_type: String,
    pub currency_code: CurrencyCode,
    pub inr_equiv_total_paise: Paise,
    pub fx_rate_bps: u32,
    pub seller_state_code: String,
    pub seller_gstin: Option<String>,
    pub buyer_state_code: String,
    pub buyer_country_code: String,
    pub buyer_gstin: Option<String>,
    pub lines: Vec<PlatformInvoiceLineSnapshot>,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub round_off_minor: i64,
    pub late_fee_minor: Paise,
    pub total_minor: Paise,
    pub outstanding_minor: Paise,
    pub credited_minor: Paise,
    pub status: String,
    pub issued_at_ms: i64,
    pub due_at_ms: i64,
    pub paid_at_ms: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformCreditNoteDto {
    pub id: PlatformCreditNoteId,
    pub shop_id: ShopId,
    pub original_invoice_id: PlatformInvoiceId,
    pub credit_note_number: String,
    pub adjustment_kind: String,
    pub reason: String,
    pub refund_mode: String,
    pub provider_refund_ref: Option<String>,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub round_off_minor: i64,
    pub total_minor: Paise,
    pub netted_lines: Vec<PlatformInvoiceLineSnapshot>,
    pub issued_at_ms: i64,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformEventDto {
    pub id: PlatformEventId,
    pub shop_id: ShopId,
    pub actor_label: String,
    pub event_kind: String,
    pub summary: String,
    pub payload: Value,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSwitchEstimateDto {
    pub shop_id: ShopId,
    pub from_plan_key: String,
    pub to_plan_key: String,
    pub cross_cadence_reset: bool,
    pub unused_old_credit_minor: Paise,
    pub new_charge_before_credit_minor: Paise,
    pub net_delta_minor: i64,
    pub tax_delta_minor: i64,
    pub total_payable_now_minor: Paise,
    pub credit_issued_minor: Paise,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StartTenantSubscriptionOutcome {
    pub subscription: crate::models::TenantPlatformSubscriptionDto,
    pub initial_cycle: Option<PlatformCycleDto>,
    pub initial_invoice: Option<PlatformInvoiceDto>,
    pub portal_client_secret: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformSweepSummary {
    pub scanned: usize,
    pub pre_debit_notified: usize,
    pub mit_charged: usize,
    pub cit_fallback: usize,
    pub grace_entered: usize,
    pub halted: usize,
    pub orphaned_canceled: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformWebhookOutcome {
    pub provider_id: String,
    pub external_event_id: String,
    pub event_kind: String,
    pub deduplicated_noop: bool,
    pub subscription_id: Option<PlatformSubscriptionId>,
    pub cycle_id: Option<PlatformCycleId>,
    pub mandate_id: Option<storeos_kernel::types::PlatformMandateId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformRevenueSnapshotDto {
    pub day_key: String,
    pub currency_code: CurrencyCode,
    pub total_tenants: u64,
    pub trial_tenants: u64,
    pub active_paid_tenants: u64,
    pub active_free_tenants: u64,
    pub past_due_tenants: u64,
    pub halted_tenants: u64,
    pub mrr_minor: Paise,
    pub arr_minor: Paise,
    pub arpu_minor: Paise,
    pub overage_rev_minor: Paise,
    pub gmv_fee_rev_minor: Paise,
    pub creator_rev_share_minor: Paise,
    pub tds_withheld_minor: Paise,
    pub plan_breakdown: BTreeMap<String, u64>,
    pub computed_at_ms: i64,
}
