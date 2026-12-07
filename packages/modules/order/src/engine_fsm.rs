//! Exhaustive finite-state-machine guards, lock/invoice fences, % delivered/billed metrics,
//! Hyperswitch dispute refund headroom, COD-UPI swap gates, and Admin RTO policy evaluation.

use crate::models::{
    OrderFulfillmentStatus, OrderLineItemDto, OrderPaymentMode, OrderPaymentStatus,
    OrderRecordDto, OrderStatus,
};
use crate::models_ops::{OrderChangeStatus, ReturnStatus, StoreOrderPolicyDto};
use storeos_fulfillment::engine_cod_rto::assess_rto_risk;
use storeos_fulfillment::models_logistics::{RtoAssessment, RtoSignals};
use storeos_kernel::types::EngineError;

/// Strict exhaustive order lifecycle FSM transition matrix (zero catch-all wildcards).
pub fn transition_order_status(from: OrderStatus, to: OrderStatus) -> Result<OrderStatus, EngineError> {
    use OrderStatus::*;
    let ok = match (from, to) {
        (a, b) if a == b => true,
        (Draft, Pending | RequiresAction | Confirmed | Canceled | Archived) => true,
        (Pending, RequiresAction | OnHold | Confirmed | Canceled | Expired | RtoInitiated) => true,
        (RequiresAction, OnHold | Confirmed | Canceled | Expired | RtoInitiated) => true,
        (OnHold, RequiresAction | Confirmed | Canceled | Archived) => true,
        (Confirmed, Completed | Canceled | RtoInitiated | Returned | Archived) => true,
        (RtoInitiated, RtoDelivered | Canceled) => true,
        (RtoDelivered, Returned | Archived) => true,
        (Completed, Returned | Archived) => true,
        (Returned, Archived) => true,
        (Canceled, Archived) => true,
        (Expired, Archived) => true,
        (
            Draft | Pending | RequiresAction | OnHold | Confirmed | Completed | Canceled | Expired
            | RtoInitiated | RtoDelivered | Returned | Archived,
            _,
        ) => false,
    };
    if ok {
        Ok(to)
    } else {
        Err(EngineError::Conflict {
            message: format!("Illegal order status transition from '{from}' to '{to}'"),
        })
    }
}

pub fn transition_order_change_status(
    from: OrderChangeStatus,
    to: OrderChangeStatus,
) -> Result<OrderChangeStatus, EngineError> {
    use OrderChangeStatus::*;
    let ok = match (from, to) {
        (Pending, Requested | Confirmed | Declined | Canceled) => true,
        (Requested, Confirmed | Declined | Canceled) => true,
        (Confirmed | Declined | Canceled, _)
        | (Pending, Pending)
        | (Requested, Pending | Requested) => false,
    };
    if ok {
        Ok(to)
    } else {
        Err(EngineError::Conflict {
            message: format!("Illegal order change transition '{from}' -> '{to}'"),
        })
    }
}

pub fn transition_return_status(from: ReturnStatus, to: ReturnStatus) -> Result<ReturnStatus, EngineError> {
    use ReturnStatus::*;
    let ok = match (from, to) {
        (Open, Open | Approved | PartiallyReceived | Received | Canceled) => true,
        (Requested, Requested | Approved | PartiallyReceived | Received | Canceled) => true,
        (Approved, Approved | PartiallyReceived | Received | Canceled) => true,
        (PartiallyReceived, PartiallyReceived | Received | Canceled) => true,
        (Received, Received | Refunded) => true,
        (Refunded, Refunded) | (Canceled, Canceled) => true,
        (Open, Requested | Refunded)
        | (Requested, Open | Refunded)
        | (Approved, Open | Requested | Refunded)
        | (PartiallyReceived, Open | Requested | Approved | Refunded)
        | (Received, Open | Requested | Approved | PartiallyReceived | Canceled)
        | (Refunded | Canceled, _) => false,
    };
    if ok {
        Ok(to)
    } else {
        Err(EngineError::Conflict {
            message: format!("Illegal return status transition '{from}' -> '{to}'"),
        })
    }
}

/// Enforces order lock + invoicing closure + terminal guards before edits or cancellation.
pub fn ensure_order_mutable(order: &OrderRecordDto, op: &str) -> Result<(), EngineError> {
    if order.is_locked {
        return Err(EngineError::Conflict {
            message: format!("Order '{}' is locked; unlock before {op}", order.display_id),
        });
    }
    if order.status.is_terminal() {
        return Err(EngineError::Conflict {
            message: format!(
                "Cannot {op} terminal order '{}' in status '{}'",
                order.display_id, order.status
            ),
        });
    }
    Ok(())
}

/// Ensures order can safely cancel (respects lock, invoicing closure, shipment/RTO, and delivery).
pub fn ensure_order_cancellable(order: &OrderRecordDto, items: &[OrderLineItemDto]) -> Result<(), EngineError> {
    ensure_order_mutable(order, "cancel")?;
    if order.invoicing_closed || order.invoice_id.is_some() {
        return Err(EngineError::Conflict {
            message: "Cannot cancel invoiced order directly; issue a Credit Note instead".to_string(),
        });
    }
    if matches!(
        order.fulfillment_status,
        OrderFulfillmentStatus::PartiallyShipped
            | OrderFulfillmentStatus::Shipped
            | OrderFulfillmentStatus::PartiallyDelivered
            | OrderFulfillmentStatus::Delivered
            | OrderFulfillmentStatus::PartiallyReturned
            | OrderFulfillmentStatus::Returned
            | OrderFulfillmentStatus::RtoInitiated
            | OrderFulfillmentStatus::RtoDelivered
    ) || items
        .iter()
        .any(|i| i.shipped_quantity > 0 || i.delivered_quantity > 0 || i.packed_quantity > 0)
    {
        return Err(EngineError::Conflict {
            message: "Order already packed/shipped/delivered and cannot be canceled pre-dispatch"
                .to_string(),
        });
    }
    Ok(())
}

/// Blocks COD-to-UPI swap once courier has shipped or triggered RTO (StoreOS V1 bugfix!).
pub fn ensure_cod_upi_swap_allowed(order: &OrderRecordDto) -> Result<(), EngineError> {
    ensure_order_mutable(order, "swap COD to UPI")?;
    if !matches!(order.payment_mode, OrderPaymentMode::Cod | OrderPaymentMode::AdvanceCod) {
        return Err(EngineError::Validation {
            code: "ORDER_NOT_COD",
            message: "Only COD or Advance-COD orders can swap to Prepaid UPI".to_string(),
        });
    }
    if matches!(
        order.status,
        OrderStatus::RtoInitiated | OrderStatus::RtoDelivered | OrderStatus::Completed | OrderStatus::Returned
    ) || matches!(
        order.fulfillment_status,
        OrderFulfillmentStatus::Shipped
            | OrderFulfillmentStatus::Delivered
            | OrderFulfillmentStatus::RtoInitiated
            | OrderFulfillmentStatus::RtoDelivered
    ) {
        return Err(EngineError::Conflict {
            message: "COD-to-UPI swap is locked after dispatch, delivery, or RTO".to_string(),
        });
    }
    Ok(())
}

/// Computes Hyperswitch chargeback-safe refund ceiling (`paid - refunded - active_disputed`).
pub fn compute_refund_headroom(
    paid_minor: i64,
    refunded_minor: i64,
    active_disputed_minor: i64,
) -> Result<i64, EngineError> {
    let blocked = refunded_minor
        .checked_add(active_disputed_minor.max(0))
        .ok_or(EngineError::MathOverflow)?;
    Ok(paid_minor.saturating_sub(blocked).max(0))
}

/// Validates refund amount strictly against dispute-adjusted headroom.
pub fn validate_refund_within_headroom(
    paid_minor: i64,
    refunded_minor: i64,
    active_disputed_minor: i64,
    requested_minor: i64,
) -> Result<(), EngineError> {
    if requested_minor <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_REFUND_AMOUNT",
            message: "Refund amount must be positive".to_string(),
        });
    }
    let headroom = compute_refund_headroom(paid_minor, refunded_minor, active_disputed_minor)?;
    if requested_minor > headroom {
        return Err(EngineError::Conflict {
            message: format!(
                "Refund {requested_minor} exceeds available headroom {headroom} (paid {paid_minor}, refunded {refunded_minor}, disputed {active_disputed_minor})"
            ),
        });
    }
    Ok(())
}

/// Derives `OrderPaymentStatus` deterministically from ledger totals and dispute holds.
pub fn derive_order_payment_status(
    current_total_minor: i64,
    paid_minor: i64,
    refunded_minor: i64,
    active_disputed_minor: i64,
    order_status: OrderStatus,
) -> OrderPaymentStatus {
    if matches!(order_status, OrderStatus::Canceled | OrderStatus::Expired) && paid_minor == 0 {
        return OrderPaymentStatus::Canceled;
    }
    if active_disputed_minor > 0 {
        return OrderPaymentStatus::ChargebackDisputed;
    }
    if paid_minor == 0 {
        return if current_total_minor == 0 {
            OrderPaymentStatus::Captured
        } else {
            OrderPaymentStatus::NotPaid
        };
    }
    if refunded_minor >= paid_minor {
        return OrderPaymentStatus::Refunded;
    }
    if refunded_minor > 0 {
        return OrderPaymentStatus::PartiallyRefunded;
    }
    if paid_minor > current_total_minor {
        return OrderPaymentStatus::Overcharged;
    }
    if paid_minor == current_total_minor {
        OrderPaymentStatus::Captured
    } else {
        OrderPaymentStatus::PartiallyCaptured
    }
}

/// Derives `OrderFulfillmentStatus` from active item quantities and order lifecycle state.
pub fn derive_order_fulfillment_status(
    items: &[OrderLineItemDto],
    order_status: OrderStatus,
) -> OrderFulfillmentStatus {
    match order_status {
        OrderStatus::RtoInitiated => return OrderFulfillmentStatus::RtoInitiated,
        OrderStatus::RtoDelivered => return OrderFulfillmentStatus::RtoDelivered,
        OrderStatus::Canceled | OrderStatus::Expired => return OrderFulfillmentStatus::Canceled,
        _ => {}
    }
    let active_items: Vec<&OrderLineItemDto> = items
        .iter()
        .filter(|i| !i.is_closed && i.quantity > 0)
        .collect();
    if active_items.is_empty() {
        return OrderFulfillmentStatus::NotFulfilled;
    }

    let total_orig: i64 = active_items.iter().map(|i| i.quantity).sum();
    let total_returned: i64 = active_items
        .iter()
        .map(|i| i.return_received_quantity + i.return_dismissed_quantity)
        .sum();
    if total_orig > 0 && total_returned >= total_orig {
        return OrderFulfillmentStatus::Returned;
    }
    if total_returned > 0 {
        return OrderFulfillmentStatus::PartiallyReturned;
    }

    let ship_items: Vec<&&OrderLineItemDto> = active_items
        .iter()
        .filter(|i| i.requires_shipping)
        .collect();
    if ship_items.is_empty() {
        return OrderFulfillmentStatus::Delivered;
    }

    let req_qty: i64 = ship_items.iter().map(|i| i.quantity).sum();
    let delivered: i64 = ship_items.iter().map(|i| i.delivered_quantity).sum();
    let shipped: i64 = ship_items.iter().map(|i| i.shipped_quantity).sum();
    let fulfilled: i64 = ship_items.iter().map(|i| i.fulfilled_quantity).sum();

    if delivered >= req_qty {
        OrderFulfillmentStatus::Delivered
    } else if delivered > 0 {
        OrderFulfillmentStatus::PartiallyDelivered
    } else if shipped >= req_qty {
        OrderFulfillmentStatus::Shipped
    } else if shipped > 0 {
        OrderFulfillmentStatus::PartiallyShipped
    } else if fulfilled >= req_qty {
        OrderFulfillmentStatus::Fulfilled
    } else if fulfilled > 0 {
        OrderFulfillmentStatus::PartiallyFulfilled
    } else {
        OrderFulfillmentStatus::NotFulfilled
    }
}

/// Computes `% delivered` and `% billed` progress in basis points (`0..=10_000`), ignoring closed rows unless all closed.
pub fn derive_progress_bps(
    items: &[OrderLineItemDto],
    current_total_minor: i64,
    paid_minor: i64,
) -> (i64, i64) {
    let open: Vec<&OrderLineItemDto> = items.iter().filter(|i| !i.is_closed).collect();
    let scope: Vec<&OrderLineItemDto> = if open.is_empty() {
        items.iter().collect()
    } else {
        open
    };
    let req_ship: i64 = scope
        .iter()
        .filter(|i| i.requires_shipping)
        .map(|i| i.quantity.max(0))
        .sum();
    let deliv_ship: i64 = scope
        .iter()
        .filter(|i| i.requires_shipping)
        .map(|i| i.delivered_quantity.clamp(0, i.quantity.max(0)))
        .sum();

    let delivered_bps = if req_ship == 0 {
        10_000
    } else {
        ((i128::from(deliv_ship) * 10_000) / i128::from(req_ship))
            .clamp(0, 10_000) as i64
    };
    let billed_bps = if current_total_minor <= 0 {
        10_000
    } else {
        ((i128::from(paid_minor.max(0)) * 10_000) / i128::from(current_total_minor))
            .clamp(0, 10_000) as i64
    };
    (delivered_bps, billed_bps)
}

/// Evaluates Admin-configurable RTO thresholds dynamically on top of `storeos_fulfillment::assess_rto_risk`.
pub fn evaluate_policy_rto_verdict(
    policy: &StoreOrderPolicyDto,
    signals: &RtoSignals,
) -> (RtoAssessment, bool, bool) {
    let mut assessment = assess_rto_risk(signals);
    if !policy.rto_shield_enabled {
        assessment.hide_cod = false;
        assessment.require_cod_otp = false;
        return (assessment, false, false);
    }
    let score = i64::from(assessment.score);
    let hide_cod = score >= policy.rto_hide_cod_threshold;
    let require_otp = score >= policy.rto_cod_otp_threshold;
    assessment.hide_cod = hide_cod;
    assessment.require_cod_otp = require_otp;
    (assessment, hide_cod, require_otp)
}
