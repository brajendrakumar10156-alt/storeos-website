//! Typed SaaS platform billing domain events wrapped by `DomainEvent::PlatformBilling`
//! so `events.rs` stays well within `<= 450` lines.

use crate::types::{
    CurrencyCode, Paise, PlatformCreditNoteId, PlatformCycleId, PlatformInvoiceId,
    PlatformMandateId, PlatformPartnerId, PlatformPayoutBatchId, PlatformSubscriptionId,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlatformBillingEvent {
    SubscriptionCreated {
        subscription_id: PlatformSubscriptionId,
        plan_key: String,
    },
    SubscriptionActivated {
        subscription_id: PlatformSubscriptionId,
        plan_key: String,
    },
    PreDebitDue {
        subscription_id: PlatformSubscriptionId,
        cycle_id: PlatformCycleId,
        amount_minor: Paise,
        currency: CurrencyCode,
        debit_at_ms: i64,
    },
    CyclePaid {
        subscription_id: PlatformSubscriptionId,
        cycle_id: PlatformCycleId,
        amount_minor: Paise,
        currency: CurrencyCode,
    },
    PaymentFailed {
        subscription_id: PlatformSubscriptionId,
        cycle_id: PlatformCycleId,
        attempt: u32,
        reason: String,
    },
    GraceEntered {
        subscription_id: PlatformSubscriptionId,
        grace_ends_at_ms: i64,
    },
    TenantHalted {
        subscription_id: PlatformSubscriptionId,
        reason: String,
    },
    TenantUnhalted {
        subscription_id: PlatformSubscriptionId,
        next_state: String,
    },
    PlanSwitched {
        subscription_id: PlatformSubscriptionId,
        from_plan_key: String,
        to_plan_key: String,
        proration_delta_minor: i64,
    },
    QuotaExceeded {
        resource_key: String,
        limit: i64,
        used: i64,
    },
    CreditNoteIssued {
        credit_note_id: PlatformCreditNoteId,
        invoice_id: PlatformInvoiceId,
        total_minor: Paise,
    },
    PayoutSettled {
        partner_id: PlatformPartnerId,
        batch_id: PlatformPayoutBatchId,
        net_payout_minor: Paise,
        tds_minor: Paise,
    },
    MandateRevoked {
        mandate_id: PlatformMandateId,
        reason: String,
    },
}

impl PlatformBillingEvent {
    pub const fn event_name(&self) -> &'static str {
        match self {
            Self::SubscriptionCreated { .. } => "platform_billing.subscription_created",
            Self::SubscriptionActivated { .. } => "platform_billing.subscription_activated",
            Self::PreDebitDue { .. } => "platform_billing.pre_debit_due",
            Self::CyclePaid { .. } => "platform_billing.cycle_paid",
            Self::PaymentFailed { .. } => "platform_billing.payment_failed",
            Self::GraceEntered { .. } => "platform_billing.grace_entered",
            Self::TenantHalted { .. } => "platform_billing.tenant_halted",
            Self::TenantUnhalted { .. } => "platform_billing.tenant_unhalted",
            Self::PlanSwitched { .. } => "platform_billing.plan_switched",
            Self::QuotaExceeded { .. } => "platform_billing.quota_exceeded",
            Self::CreditNoteIssued { .. } => "platform_billing.credit_note_issued",
            Self::PayoutSettled { .. } => "platform_billing.payout_settled",
            Self::MandateRevoked { .. } => "platform_billing.mandate_revoked",
        }
    }
}
