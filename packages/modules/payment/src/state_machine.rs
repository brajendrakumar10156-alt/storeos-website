//! Fail-closed Payment Collection, Session, Attempt & Refund state transition validators
//! and checked integer over-capture / over-refund / currency guards.

use crate::models::{AttemptStatus, CollectionStatus, RefundStatus, SessionStatus};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};

pub fn validate_session_transition(from: SessionStatus, to: SessionStatus) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            SessionStatus::Pending | SessionStatus::RequiresMore,
            SessionStatus::RequiresMore
                | SessionStatus::Authorized
                | SessionStatus::Captured
                | SessionStatus::Error
                | SessionStatus::Canceled
        ) | (
            SessionStatus::Authorized,
            SessionStatus::Captured | SessionStatus::Canceled
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "payment_session",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_attempt_transition(from: AttemptStatus, to: AttemptStatus) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            AttemptStatus::Started | AttemptStatus::AuthenticationPending,
            AttemptStatus::AuthenticationPending
                | AttemptStatus::Authorized
                | AttemptStatus::PartialCharged
                | AttemptStatus::Charged
                | AttemptStatus::Failure
                | AttemptStatus::Voided
                | AttemptStatus::AutoRefunded
        ) | (
            AttemptStatus::Authorized | AttemptStatus::PartialCharged,
            AttemptStatus::PartialCharged
                | AttemptStatus::Charged
                | AttemptStatus::Voided
                | AttemptStatus::AutoRefunded
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "payment_attempt",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

pub fn validate_refund_transition(from: RefundStatus, to: RefundStatus) -> Result<(), EngineError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            RefundStatus::PendingApproval,
            RefundStatus::PendingGateway | RefundStatus::Succeeded | RefundStatus::Rejected
        ) | (
            RefundStatus::PendingGateway,
            RefundStatus::Succeeded | RefundStatus::Failed
        ) | (RefundStatus::Failed, RefundStatus::PendingGateway)
    );
    if allowed {
        Ok(())
    } else {
        Err(EngineError::InvalidStateTransition {
            entity: "refund",
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

/// Computes aggregate `CollectionStatus` accurately from authorized/captured totals.
pub fn derive_collection_status(
    total_target: Paise,
    authorized_total: Paise,
    captured_total: Paise,
    is_canceled: bool,
) -> CollectionStatus {
    if is_canceled && captured_total.0 == 0 {
        return CollectionStatus::Canceled;
    }
    if total_target.0 > 0 && captured_total.0 >= total_target.0 {
        return CollectionStatus::Captured;
    }
    if captured_total.0 > 0 {
        return CollectionStatus::PartiallyCaptured;
    }
    if total_target.0 > 0 && authorized_total.0 >= total_target.0 {
        return CollectionStatus::Authorized;
    }
    if authorized_total.0 > 0 {
        return CollectionStatus::PartiallyAuthorized;
    }
    CollectionStatus::Awaiting
}

pub fn ensure_capture_within_authorized(
    authorized: Paise,
    already_captured: Paise,
    requested_capture: Paise,
) -> Result<Paise, EngineError> {
    authorized.validate_d1_safe()?;
    already_captured.validate_d1_safe()?;
    requested_capture.validate_d1_safe()?;
    if requested_capture.0 <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_CAPTURE_AMOUNT",
            message: "Capture amount must be strictly positive".to_string(),
        });
    }
    let remaining = authorized
        .0
        .checked_sub(already_captured.0)
        .ok_or(EngineError::MathOverflow)?;
    if requested_capture.0 > remaining {
        return Err(EngineError::Validation {
            code: "OVER_CAPTURE_FORBIDDEN",
            message: format!(
                "Requested capture ({}) exceeds remaining authorized balance ({remaining})",
                requested_capture.0
            ),
        });
    }
    let next = already_captured.checked_add(requested_capture)?;
    next.validate_d1_safe()?;
    Ok(next)
}

pub fn ensure_refund_within_captured(
    captured: Paise,
    already_refunded: Paise,
    requested_refund: Paise,
) -> Result<Paise, EngineError> {
    captured.validate_d1_safe()?;
    already_refunded.validate_d1_safe()?;
    requested_refund.validate_d1_safe()?;
    if requested_refund.0 <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_REFUND_AMOUNT",
            message: "Refund amount must be strictly positive".to_string(),
        });
    }
    let remaining = captured
        .0
        .checked_sub(already_refunded.0)
        .ok_or(EngineError::MathOverflow)?;
    if requested_refund.0 > remaining {
        return Err(EngineError::Validation {
            code: "REFUND_EXCEEDS_CAPTURED",
            message: format!(
                "Requested refund ({}) exceeds remaining refundable balance ({remaining})",
                requested_refund.0
            ),
        });
    }
    let next = already_refunded.checked_add(requested_refund)?;
    next.validate_d1_safe()?;
    Ok(next)
}

pub fn validate_same_currency(expected: CurrencyCode, got: CurrencyCode) -> Result<(), EngineError> {
    if expected != got {
        return Err(EngineError::CurrencyMismatch {
            expected: expected.as_str().to_string(),
            got: got.as_str().to_string(),
        });
    }
    Ok(())
}
