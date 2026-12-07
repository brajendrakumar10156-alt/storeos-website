//! Exhaustive FSM transition guards and commercial/RBI/GST input validators for `storeos-subscription`.

use crate::inputs::CreatePlanInput;
use crate::models::{
    CycleStatus, InvoiceTiming, MandateStatus, SubscriptionStatus, MIN_RBI_PRE_DEBIT_LEAD_HOURS,
};
use storeos_kernel::types::{EngineError, Paise};
use storeos_mod_common::BillingInterval;
use storeos_tax::validators::validate_gst_hsn_sac;

pub fn validate_subscription_transition(
    from: SubscriptionStatus,
    to: SubscriptionStatus,
) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            SubscriptionStatus::Incomplete,
            SubscriptionStatus::Active | SubscriptionStatus::Canceled | SubscriptionStatus::Expired
        ) | (
            SubscriptionStatus::Trialing,
            SubscriptionStatus::Active
                | SubscriptionStatus::Paused
                | SubscriptionStatus::PastDue
                | SubscriptionStatus::Canceled
                | SubscriptionStatus::Expired
        ) | (
            SubscriptionStatus::Active,
            SubscriptionStatus::Paused
                | SubscriptionStatus::PastDue
                | SubscriptionStatus::Canceled
                | SubscriptionStatus::Expired
                | SubscriptionStatus::Completed
        ) | (
            SubscriptionStatus::Paused,
            SubscriptionStatus::Active | SubscriptionStatus::Canceled | SubscriptionStatus::Expired
        ) | (
            SubscriptionStatus::PastDue,
            SubscriptionStatus::Active
                | SubscriptionStatus::Unpaid
                | SubscriptionStatus::Canceled
                | SubscriptionStatus::Expired
        ) | (
            SubscriptionStatus::Unpaid,
            SubscriptionStatus::Active | SubscriptionStatus::Canceled | SubscriptionStatus::Expired
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "customer_subscription",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_cycle_transition(from: CycleStatus, to: CycleStatus) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            CycleStatus::Scheduled,
            CycleStatus::PreDebitNotified
                | CycleStatus::AwaitingCustomerAction
                | CycleStatus::ChargingMit
                | CycleStatus::PaymentPending
                | CycleStatus::Paid
                | CycleStatus::Skipped
                | CycleStatus::Credited
                | CycleStatus::Voided
        ) | (
            CycleStatus::PreDebitNotified,
            CycleStatus::AwaitingCustomerAction
                | CycleStatus::ChargingMit
                | CycleStatus::PaymentPending
                | CycleStatus::Paid
                | CycleStatus::Skipped
                | CycleStatus::Voided
        ) | (
            CycleStatus::AwaitingCustomerAction
                | CycleStatus::ChargingMit
                | CycleStatus::PaymentPending,
            CycleStatus::Paid | CycleStatus::Retrying | CycleStatus::Failed | CycleStatus::Voided
        ) | (
            CycleStatus::Retrying,
            CycleStatus::ChargingMit
                | CycleStatus::AwaitingCustomerAction
                | CycleStatus::PaymentPending
                | CycleStatus::Paid
                | CycleStatus::Failed
                | CycleStatus::Voided
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "subscription_cycle",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_mandate_transition(
    from: MandateStatus,
    to: MandateStatus,
) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            MandateStatus::PendingAuth,
            MandateStatus::Active | MandateStatus::Revoked | MandateStatus::Failed | MandateStatus::Expired
        ) | (
            MandateStatus::Active,
            MandateStatus::Paused
                | MandateStatus::Exhausted
                | MandateStatus::Revoked
                | MandateStatus::Expired
        ) | (
            MandateStatus::Paused,
            MandateStatus::Active | MandateStatus::Revoked | MandateStatus::Expired
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "subscription_mandate",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_rbi_policy_bounds(
    require_pre_debit: bool,
    lead_hours: i64,
    afa_limit_minor: i64,
) -> Result<(), EngineError> {
    if !(0..=168).contains(&lead_hours) {
        return Err(EngineError::Validation {
            code: "INVALID_RBI_LEAD_HOURS",
            message: "pre_debit_lead_hours must be within 0..=168".to_string(),
        });
    }
    if require_pre_debit && lead_hours < MIN_RBI_PRE_DEBIT_LEAD_HOURS {
        return Err(EngineError::Validation {
            code: "INVALID_RBI_LEAD_HOURS",
            message: "India RBI e-Mandate pre-debit notification requires at least 24 hours lead time"
                .to_string(),
        });
    }
    if afa_limit_minor < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_AFA_LIMIT",
            message: "auto_debit_afa_limit_minor cannot be negative".to_string(),
        });
    }
    let _ = Paise(afa_limit_minor).validate_d1_safe()?;
    Ok(())
}

pub fn validate_gst_rate_bps(bps: u32) -> Result<u32, EngineError> {
    if bps > 4_000 {
        return Err(EngineError::Validation {
            code: "INVALID_GST_RATE_BPS",
            message: "gst_rate_bps must lie within 0..=4000 (40% max)".to_string(),
        });
    }
    Ok(bps)
}

pub fn validate_plan_commercials(input: &CreatePlanInput) -> Result<(), EngineError> {
    if input.interval_count == 0 || input.interval_count > 366 {
        return Err(EngineError::Validation {
            code: "INVALID_INTERVAL_COUNT",
            message: "interval_count must be 1..=366".to_string(),
        });
    }
    if matches!(
        input.billing_interval,
        BillingInterval::Day | BillingInterval::Week
    ) && input.follow_calendar_months
    {
        return Err(EngineError::Validation {
            code: "INVALID_CALENDAR_ALIGNMENT",
            message: "follow_calendar_months is valid only for MONTH, QUARTER, or YEAR intervals"
                .to_string(),
        });
    }
    input.base_amount_minor.validate_d1_safe()?;
    if input.base_amount_minor.0 < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_PLAN_AMOUNT",
            message: "base_amount_minor cannot be negative".to_string(),
        });
    }
    if let Some(setup) = input.setup_fee_minor {
        setup.validate_d1_safe()?;
        if setup.0 < 0 {
            return Err(EngineError::Validation {
                code: "INVALID_SETUP_FEE",
                message: "setup_fee_minor cannot be negative".to_string(),
            });
        }
    }
    if let Some(day) = input.custom_anchor_day
        && !(1..=31).contains(&day)
    {
        return Err(EngineError::Validation {
            code: "INVALID_CUSTOM_ANCHOR_DAY",
            message: "custom_anchor_day must be 1..=31".to_string(),
        });
    }
    let discount_bps = input.subscribe_discount_bps.unwrap_or(0);
    if discount_bps > 10_000 {
        return Err(EngineError::Validation {
            code: "INVALID_DISCOUNT_BPS",
            message: "subscribe_discount_bps cannot exceed 10000".to_string(),
        });
    }
    let late_bps = input.late_fee_bps.unwrap_or(0);
    if late_bps > 2_000 {
        return Err(EngineError::Validation {
            code: "INVALID_LATE_FEE_BPS",
            message: "late_fee_bps cannot exceed 2000 (20%)".to_string(),
        });
    }
    let trial_days = input.trial_days.unwrap_or(0);
    if trial_days > 365 {
        return Err(EngineError::Validation {
            code: "INVALID_TRIAL_DAYS",
            message: "trial_days cannot exceed 365".to_string(),
        });
    }
    let dunning = input.max_dunning_attempts.unwrap_or(3);
    if !(1..=10).contains(&dunning) {
        return Err(EngineError::Validation {
            code: "INVALID_DUNNING_ATTEMPTS",
            message: "max_dunning_attempts must be 1..=10".to_string(),
        });
    }
    let grace = input.grace_period_days.unwrap_or(7);
    if grace > 60 {
        return Err(EngineError::Validation {
            code: "INVALID_GRACE_PERIOD",
            message: "grace_period_days cannot exceed 60".to_string(),
        });
    }
    let due_days = input.days_until_due.unwrap_or(0);
    if due_days > 60 {
        return Err(EngineError::Validation {
            code: "INVALID_DUE_DAYS",
            message: "days_until_due cannot exceed 60".to_string(),
        });
    }
    let min_c = input.min_cycles.unwrap_or(0);
    if let Some(max_c) = input.max_cycles
        && (max_c == 0 || max_c < min_c)
    {
        return Err(EngineError::Validation {
            code: "INVALID_CYCLE_BOUNDS",
            message: "max_cycles must be >= 1 and >= min_cycles".to_string(),
        });
    }
    if matches!(
        input.invoice_timing.unwrap_or_default(),
        InvoiceTiming::DaysBeforeStart
    ) && input.days_before_start.unwrap_or(0) == 0
    {
        return Err(EngineError::Validation {
            code: "INVALID_DAYS_BEFORE_START",
            message: "days_before_start must be >= 1 when invoice_timing is DAYS_BEFORE_START"
                .to_string(),
        });
    }
    let hsn = input.hsn_sac_code.as_deref().unwrap_or("998314");
    let _ = validate_gst_hsn_sac(hsn)?;
    let _ = validate_gst_rate_bps(input.gst_rate_bps.unwrap_or(0))?;
    let rbi_on = input.require_rbi_pre_debit_notice.unwrap_or(true);
    let lead = input.pre_debit_lead_hours.unwrap_or(26);
    let afa = input.auto_debit_afa_limit_minor.map_or(1_500_000, |p| p.0);
    validate_rbi_policy_bounds(rbi_on, lead, afa)?;
    for item in &input.items {
        item.unit_amount_minor.validate_d1_safe()?;
        if item.unit_amount_minor.0 < 0 || item.default_qty == 0 || item.min_qty == 0 || item.max_qty < item.min_qty {
            return Err(EngineError::Validation {
                code: "INVALID_PLAN_ITEM_BOUNDS",
                message: format!("Plan item '{}' has invalid price or qty bounds", item.title),
            });
        }
        let item_hsn = item.hsn_sac_code.as_deref().unwrap_or(hsn);
        let _ = validate_gst_hsn_sac(item_hsn)?;
        let _ = validate_gst_rate_bps(item.gst_rate_bps)?;
    }
    Ok(())
}

pub fn validate_non_negative_epoch_ms(ts: i64, label: &str) -> Result<i64, EngineError> {
    if ts < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_TIMESTAMP",
            message: format!("{label} timestamp cannot be negative"),
        });
    }
    Ok(ts)
}
