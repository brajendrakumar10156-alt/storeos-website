//! Strict Fulfillment 1/2/3-step Pick-Pack-Ship FSM + Packing & e-Waybill transition guards.

use crate::models::{FulfillmentStatus, FulfillmentWorkflowMode};
use storeos_kernel::types::EngineError;

/// Validates legal Fulfillment state machine transitions (1/2/3-step Pick-Pack-Ship & NDR/RTO).
pub fn assert_can_transition_fulfillment(
    current: FulfillmentStatus,
    next: FulfillmentStatus,
    mode: FulfillmentWorkflowMode,
    is_return: bool,
    full_pack_verified: bool,
    eway_status: Option<&str>,
) -> Result<(), EngineError> {
    if current == next {
        return Ok(());
    }
    if matches!(next, FulfillmentStatus::Canceled) {
        return assert_can_cancel_fulfillment(current, eway_status);
    }

    if matches!(
        next,
        FulfillmentStatus::Manifested | FulfillmentStatus::PickedUp
    ) && !full_pack_verified
        && !matches!(mode, FulfillmentWorkflowMode::OneStepShipOnly)
    {
        return Err(EngineError::Validation {
            code: "PACKING_SLIP_INCOMPLETE",
            message: "All shippable items must be fully packed via packing slips before dispatch".to_string(),
        });
    }

    let allowed = match (current, next) {
        // 1/2/3-step warehouse prep transitions
        (FulfillmentStatus::Pending, FulfillmentStatus::Picking) => {
            !matches!(mode, FulfillmentWorkflowMode::OneStepShipOnly)
        }
        (FulfillmentStatus::Pending, FulfillmentStatus::Packing) => {
            matches!(mode, FulfillmentWorkflowMode::TwoStepPickShip | FulfillmentWorkflowMode::ThreeStepPickPackShip)
        }
        (FulfillmentStatus::Pending, FulfillmentStatus::Manifested) => {
            is_return || matches!(mode, FulfillmentWorkflowMode::OneStepShipOnly)
        }
        (FulfillmentStatus::Pending, FulfillmentStatus::Packed | FulfillmentStatus::PickedUp) => {
            matches!(mode, FulfillmentWorkflowMode::OneStepShipOnly)
        }
        (FulfillmentStatus::Picking, FulfillmentStatus::Packing) => true,
        (FulfillmentStatus::Picking, FulfillmentStatus::Packed) => {
            matches!(mode, FulfillmentWorkflowMode::TwoStepPickShip)
        }
        (FulfillmentStatus::Packing, FulfillmentStatus::Packed) => true,
        (FulfillmentStatus::Packed, FulfillmentStatus::Manifested | FulfillmentStatus::PickedUp) => true,
        (FulfillmentStatus::Manifested, FulfillmentStatus::PickedUp | FulfillmentStatus::InTransit) => true,
        (FulfillmentStatus::PickedUp, FulfillmentStatus::InTransit | FulfillmentStatus::ReachedHub | FulfillmentStatus::OutForDelivery | FulfillmentStatus::Delivered) => true,
        (FulfillmentStatus::InTransit, FulfillmentStatus::ReachedHub | FulfillmentStatus::OutForDelivery | FulfillmentStatus::Delivered | FulfillmentStatus::RtoInitiated) => true,
        (FulfillmentStatus::ReachedHub, FulfillmentStatus::OutForDelivery | FulfillmentStatus::DeliveryAttemptFailed | FulfillmentStatus::RtoInitiated) => true,
        (FulfillmentStatus::OutForDelivery, FulfillmentStatus::Delivered | FulfillmentStatus::DeliveryAttemptFailed | FulfillmentStatus::NdrPending | FulfillmentStatus::RtoInitiated) => true,
        (FulfillmentStatus::DeliveryAttemptFailed, FulfillmentStatus::NdrPending | FulfillmentStatus::OutForDelivery | FulfillmentStatus::RtoInitiated) => true,
        (FulfillmentStatus::NdrPending, FulfillmentStatus::OutForDelivery | FulfillmentStatus::RtoInitiated) => true,
        (FulfillmentStatus::RtoInitiated, FulfillmentStatus::RtoInTransit | FulfillmentStatus::RtoDelivered) => true,
        (FulfillmentStatus::RtoInTransit, FulfillmentStatus::RtoDelivered) => true,
        _ => false,
    };

    if !allowed {
        return Err(EngineError::InvalidStateTransition {
            entity: "fulfillment",
            from: current.as_str().to_string(),
            to: next.as_str().to_string(),
        });
    }
    Ok(())
}

/// Blocks cancellation once shipped/delivered OR when an active GST e-Waybill exists (`Rule 138`).
pub fn assert_can_cancel_fulfillment(
    current: FulfillmentStatus,
    eway_status: Option<&str>,
) -> Result<(), EngineError> {
    if has_active_eway_bill(eway_status) {
        return Err(EngineError::Validation {
            code: "ACTIVE_EWAY_BILL_BLOCKS_CANCEL",
            message: "Cancel active NIC e-Waybill first before canceling fulfillment".to_string(),
        });
    }
    if matches!(
        current,
        FulfillmentStatus::PickedUp
            | FulfillmentStatus::InTransit
            | FulfillmentStatus::ReachedHub
            | FulfillmentStatus::OutForDelivery
            | FulfillmentStatus::Delivered
            | FulfillmentStatus::RtoInitiated
            | FulfillmentStatus::RtoInTransit
            | FulfillmentStatus::RtoDelivered
    ) {
        return Err(EngineError::InvalidStateTransition {
            entity: "fulfillment",
            from: current.as_str().to_string(),
            to: FulfillmentStatus::Canceled.as_str().to_string(),
        });
    }
    Ok(())
}

pub fn has_active_eway_bill(eway_status: Option<&str>) -> bool {
    eway_status.is_some_and(|s| {
        matches!(
            s.trim().to_ascii_uppercase().as_str(),
            "CHALLAN" | "GENERATED" | "EXTENDED"
        )
    })
}

/// Prevents NDR address modification after RTO initiation or terminal delivery/cancel.
pub fn assert_can_modify_ndr_address(current: FulfillmentStatus) -> Result<(), EngineError> {
    if matches!(
        current,
        FulfillmentStatus::Delivered
            | FulfillmentStatus::RtoInitiated
            | FulfillmentStatus::RtoInTransit
            | FulfillmentStatus::RtoDelivered
            | FulfillmentStatus::Canceled
    ) {
        return Err(EngineError::InvalidStateTransition {
            entity: "fulfillment_ndr",
            from: current.as_str().to_string(),
            to: "ADDRESS_UPDATE".to_string(),
        });
    }
    Ok(())
}

/// Normalizes heterogeneous Indian & global carrier tracking strings onto canonical statuses.
pub fn normalize_tracking_status(raw: &str) -> Result<FulfillmentStatus, EngineError> {
    let clean = raw
        .trim()
        .to_ascii_uppercase()
        .replace([' ', '-'], "_");
    match clean.as_str() {
        "MANIFESTED" | "CREATED" | "PICKUP_SCHEDULED" => Ok(FulfillmentStatus::Manifested),
        "PICKED_UP" | "DISPATCHED" | "SHIPPED" => Ok(FulfillmentStatus::PickedUp),
        "IN_TRANSIT" => Ok(FulfillmentStatus::InTransit),
        "REACHED_AT_DESTINATION_HUB" | "REACHED_HUB" => Ok(FulfillmentStatus::ReachedHub),
        "OUT_FOR_DELIVERY" | "OFD" => Ok(FulfillmentStatus::OutForDelivery),
        "UNDELIVERED" | "DELIVERY_ATTEMPTED" | "DELIVERY_ATTEMPT_FAILED" => {
            Ok(FulfillmentStatus::DeliveryAttemptFailed)
        }
        "NDR" | "NDR_PENDING" => Ok(FulfillmentStatus::NdrPending),
        "DELIVERED" | "DLVD" => Ok(FulfillmentStatus::Delivered),
        "RTO" | "RTO_INITIATED" => Ok(FulfillmentStatus::RtoInitiated),
        "RTO_IN_TRANSIT" => Ok(FulfillmentStatus::RtoInTransit),
        "RTO_DELIVERED" => Ok(FulfillmentStatus::RtoDelivered),
        "CANCELLED" | "CANCELED" => Ok(FulfillmentStatus::Canceled),
        _ => Err(EngineError::Validation {
            code: "INVALID_TRACKING_STATUS",
            message: format!("Unsupported carrier tracking status '{raw}'"),
        }),
    }
}
