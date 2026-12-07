//! Exhaustive FSM guards and financial/RBI/GST/TDS validators (`storeos-platform-billing`).

use crate::inputs::{CreatePlatformCouponInput, CreatePlatformPlanInput};
use crate::models::{
    PlatformCycleStatus, PlatformMandateStatus, PlatformPayoutStatus, PlatformSubscriptionState,
    MIN_RBI_PRE_DEBIT_LEAD_HOURS,
};
use storeos_kernel::types::{EngineError, Paise};
use storeos_mod_common::{require_non_empty, BillingInterval};
use storeos_tax::validators::validate_gst_hsn_sac;

pub use crate::validators_parties::{
    validate_fee_rule_input, validate_ldc_fy, validate_opt_pan, validate_tax_party_fields,
};

pub fn validate_subscription_transition(
    from: PlatformSubscriptionState,
    to: PlatformSubscriptionState,
) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            PlatformSubscriptionState::Incomplete,
            PlatformSubscriptionState::Active
                | PlatformSubscriptionState::Trial
                | PlatformSubscriptionState::Halted
                | PlatformSubscriptionState::Canceled
        ) | (
            PlatformSubscriptionState::Trial,
            PlatformSubscriptionState::Active
                | PlatformSubscriptionState::PastDueGrace
                | PlatformSubscriptionState::Halted
                | PlatformSubscriptionState::Canceled
        ) | (
            PlatformSubscriptionState::Active,
            PlatformSubscriptionState::PastDueGrace
                | PlatformSubscriptionState::Halted
                | PlatformSubscriptionState::Canceled
        ) | (
            PlatformSubscriptionState::PastDueGrace,
            PlatformSubscriptionState::Active
                | PlatformSubscriptionState::Halted
                | PlatformSubscriptionState::Canceled
        ) | (
            PlatformSubscriptionState::Halted,
            PlatformSubscriptionState::Trial
                | PlatformSubscriptionState::Active
                | PlatformSubscriptionState::PastDueGrace
                | PlatformSubscriptionState::Canceled
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "tenant_platform_subscription",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_cycle_transition(
    from: PlatformCycleStatus,
    to: PlatformCycleStatus,
) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            PlatformCycleStatus::Scheduled,
            PlatformCycleStatus::PreDebitNotified
                | PlatformCycleStatus::AwaitingCustomerAction
                | PlatformCycleStatus::ChargingMit
                | PlatformCycleStatus::PaymentPending
                | PlatformCycleStatus::Paid
                | PlatformCycleStatus::Credited
                | PlatformCycleStatus::Voided
        ) | (
            PlatformCycleStatus::PreDebitNotified,
            PlatformCycleStatus::AwaitingCustomerAction
                | PlatformCycleStatus::ChargingMit
                | PlatformCycleStatus::PaymentPending
                | PlatformCycleStatus::Paid
                | PlatformCycleStatus::Voided
        ) | (
            PlatformCycleStatus::AwaitingCustomerAction
                | PlatformCycleStatus::ChargingMit
                | PlatformCycleStatus::PaymentPending,
            PlatformCycleStatus::Paid
                | PlatformCycleStatus::Retrying
                | PlatformCycleStatus::Failed
                | PlatformCycleStatus::Credited
                | PlatformCycleStatus::Voided
        ) | (
            PlatformCycleStatus::Retrying,
            PlatformCycleStatus::ChargingMit
                | PlatformCycleStatus::AwaitingCustomerAction
                | PlatformCycleStatus::PaymentPending
                | PlatformCycleStatus::Paid
                | PlatformCycleStatus::Failed
                | PlatformCycleStatus::Credited
                | PlatformCycleStatus::Voided
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "platform_cycle",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_mandate_transition(
    from: PlatformMandateStatus,
    to: PlatformMandateStatus,
) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            PlatformMandateStatus::PendingAuth,
            PlatformMandateStatus::Active
                | PlatformMandateStatus::Revoked
                | PlatformMandateStatus::Failed
                | PlatformMandateStatus::Expired
        ) | (
            PlatformMandateStatus::Active,
            PlatformMandateStatus::Paused
                | PlatformMandateStatus::Revoked
                | PlatformMandateStatus::Expired
        ) | (
            PlatformMandateStatus::Paused,
            PlatformMandateStatus::Active
                | PlatformMandateStatus::Revoked
                | PlatformMandateStatus::Expired
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "platform_mandate",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_payout_transition(
    from: PlatformPayoutStatus,
    to: PlatformPayoutStatus,
) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            PlatformPayoutStatus::Processing,
            PlatformPayoutStatus::Paid | PlatformPayoutStatus::Failed | PlatformPayoutStatus::Unresolved
        ) | (
            PlatformPayoutStatus::Unresolved,
            PlatformPayoutStatus::Paid | PlatformPayoutStatus::Failed
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "platform_payout_batch",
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
            message: "India RBI e-Mandate pre-debit notice requires at least 24 hours lead time"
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
            message: "gst_rate_bps must lie within 0..=4000 (40%)".to_string(),
        });
    }
    Ok(bps)
}

pub fn validate_resource_key(raw: &str, code: &'static str) -> Result<String, EngineError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(EngineError::Validation {
            code,
            message: format!("Invalid resource key '{raw}'"),
        });
    }
    Ok(trimmed)
}

pub fn validate_plan_input(input: &CreatePlatformPlanInput) -> Result<String, EngineError> {
    let key = validate_resource_key(&input.plan_key, "INVALID_PLAN_KEY")?;
    let _ = require_non_empty(&input.display_name, "INVALID_PLAN_NAME", "Display name", 120)?;
    if input.interval_count == 0 || input.interval_count > 366 {
        return Err(EngineError::Validation {
            code: "INVALID_INTERVAL_COUNT",
            message: "interval_count must be 1..=366".to_string(),
        });
    }
    if matches!(input.billing_interval, BillingInterval::Day | BillingInterval::Week)
        && input.follow_calendar_months
    {
        return Err(EngineError::Validation {
            code: "INVALID_CALENDAR_ALIGNMENT",
            message: "follow_calendar_months applies only to MONTH, QUARTER, YEAR".to_string(),
        });
    }
    input.price_minor.validate_d1_safe()?;
    if input.price_minor.0 < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_PLAN_PRICE",
            message: "price_minor cannot be negative".to_string(),
        });
    }
    if let Some(intro) = input.intro_price_minor {
        intro.validate_d1_safe()?;
        if intro.0 < 0 {
            return Err(EngineError::Validation {
                code: "INVALID_INTRO_PRICE",
                message: "intro_price_minor cannot be negative".to_string(),
            });
        }
    }
    for (cur, entry) in &input.prices {
        if cur.trim().len() != 3 || !cur.trim().bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(EngineError::Validation {
                code: "INVALID_CURRENCY_CODE",
                message: format!("Invalid currency key '{cur}' in prices map"),
            });
        }
        Paise(entry.price_minor).validate_d1_safe()?;
        if entry.price_minor < 0 {
            return Err(EngineError::Validation {
                code: "INVALID_PLAN_PRICE",
                message: "currency price_minor cannot be negative".to_string(),
            });
        }
        if let Some(iv) = entry.intro_price_minor {
            if iv < 0 {
                return Err(EngineError::Validation {
                    code: "INVALID_INTRO_PRICE",
                    message: "currency intro_price_minor cannot be negative".to_string(),
                });
            }
            Paise(iv).validate_d1_safe()?;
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
    if let Some(trial) = input.trial_days
        && trial > 365
    {
        return Err(EngineError::Validation {
            code: "INVALID_TRIAL_DAYS",
            message: "trial_days cannot exceed 365".to_string(),
        });
    }
    if let Some(sac) = input.sac_code.as_deref() {
        let cls = validate_gst_hsn_sac(sac)?;
        if !cls.is_service {
            return Err(EngineError::Validation {
                code: "INVALID_SAAS_SAC",
                message: "Platform SaaS SAC code must start with 99".to_string(),
            });
        }
    }
    validate_gst_rate_bps(input.gst_rate_bps.unwrap_or(1_800))?;
    if input.platform_fee_bps.unwrap_or(0) > 10_000 {
        return Err(EngineError::Validation {
            code: "INVALID_PLATFORM_FEE_BPS",
            message: "platform_fee_bps cannot exceed 10000".to_string(),
        });
    }
    if let Some(min_f) = input.platform_fee_min_minor
        && let Some(max_f) = input.platform_fee_max_minor
        && min_f.0 > max_f.0
    {
        return Err(EngineError::Validation {
            code: "INVALID_FEE_BOUNDS",
            message: "platform_fee_min_minor cannot exceed platform_fee_max_minor".to_string(),
        });
    }
    for (k, v) in &input.custom_quotas {
        let _ = validate_resource_key(k, "INVALID_CUSTOM_QUOTA_KEY")?;
        if *v < -1 {
            return Err(EngineError::Validation {
                code: "INVALID_QUOTA_LIMIT",
                message: "Quota limits must be >= -1 (-1 = unlimited)".to_string(),
            });
        }
    }
    for (k, spec) in &input.overage_rates {
        let _ = validate_resource_key(k, "INVALID_OVERAGE_KEY")?;
        if spec.block_units <= 0 || spec.default_minor_per_block < 0 {
            return Err(EngineError::Validation {
                code: "INVALID_OVERAGE_RATE",
                message: "block_units must be > 0 and rate >= 0".to_string(),
            });
        }
    }
    validate_rbi_policy_bounds(
        input.require_rbi_pre_debit.unwrap_or(true),
        input.pre_debit_lead_hours.unwrap_or(26),
        input.auto_debit_afa_limit_minor.map_or(1_500_000, |p| p.0),
    )?;
    Ok(key)
}

pub fn validate_coupon_input(input: &CreatePlatformCouponInput) -> Result<String, EngineError> {
    let code = require_non_empty(&input.code, "INVALID_COUPON_CODE", "Coupon code", 48)?
        .to_ascii_uppercase();
    if input.value <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_COUPON_VALUE",
            message: "Coupon value must be > 0".to_string(),
        });
    }
    if matches!(
        input.discount_kind,
        crate::models::PlatformCouponDiscountKind::PercentBps
    ) && input.value > 10_000
    {
        return Err(EngineError::Validation {
            code: "INVALID_COUPON_PERCENT",
            message: "Coupon PERCENT_BPS value cannot exceed 10000".to_string(),
        });
    }
    if let Some(m) = input.max_discount_minor {
        m.validate_d1_safe()?;
        if m.0 < 0 {
            return Err(EngineError::Validation {
                code: "INVALID_COUPON_CAP",
                message: "max_discount_minor cannot be negative".to_string(),
            });
        }
    }
    Ok(code)
}
