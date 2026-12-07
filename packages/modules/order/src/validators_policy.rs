//! Admin-panel `StoreOrderPolicyDto` merge and bounds validation (`storeos-order`).

use crate::inputs::UpdateStoreOrderPolicyInput;
use crate::models_ops::StoreOrderPolicyDto;
use crate::validators::validate_non_negative_minor;
use storeos_kernel::types::EngineError;

pub fn merge_and_validate_policy(
    existing: StoreOrderPolicyDto,
    input: UpdateStoreOrderPolicyInput,
    now_ms: i64,
) -> Result<StoreOrderPolicyDto, EngineError> {
    let mut next = existing;
    if let Some(v) = input.order_change_lock_mode {
        next.order_change_lock_mode = v;
    }
    if let Some(v) = input.cancel_mode {
        next.cancel_mode = v;
    }
    if let Some(v) = input.cancel_window_mins {
        if !(0..=525_600).contains(&v) {
            return Err(EngineError::Validation {
                code: "INVALID_CANCEL_WINDOW",
                message: "cancel_window_mins must be within 0..=525600".to_string(),
            });
        }
        next.cancel_window_mins = v;
    }
    if let Some(v) = input.require_login_for_checkout {
        next.require_login_for_checkout = v;
    }
    if let Some(v) = input.allow_guest_cancel {
        next.allow_guest_cancel = v;
    }
    if let Some(v) = input.guest_lookup_expiry_days {
        if !(1..=3650).contains(&v) {
            return Err(EngineError::Validation {
                code: "INVALID_GUEST_EXPIRY",
                message: "guest_lookup_expiry_days must be within 1..=3650".to_string(),
            });
        }
        next.guest_lookup_expiry_days = v;
    }
    if let Some(v) = input.auto_expire_unconfirmed_mins {
        if let Some(mins) = v
            && !(1..=525_600).contains(&mins)
        {
            return Err(EngineError::Validation {
                code: "INVALID_AUTO_EXPIRE",
                message: "auto_expire_unconfirmed_mins must be within 1..=525600".to_string(),
            });
        }
        next.auto_expire_unconfirmed_mins = v;
    }
    if let Some(v) = input.return_enabled {
        next.return_enabled = v;
    }
    if let Some(v) = input.refund_enabled {
        next.refund_enabled = v;
    }
    if let Some(v) = input.exchange_enabled {
        next.exchange_enabled = v;
    }
    if let Some(v) = input.return_window_days {
        if !(0..=3650).contains(&v) {
            return Err(EngineError::Validation {
                code: "INVALID_RETURN_WINDOW",
                message: "return_window_days must be within 0..=3650".to_string(),
            });
        }
        next.return_window_days = v;
    }
    if let Some(v) = input.require_unboxing_video {
        next.require_unboxing_video = v;
    }
    if let Some(v) = input.require_open_box_otp_above_minor {
        if let Some(amt) = v {
            validate_non_negative_minor(amt, "INVALID_OPEN_BOX_THRESHOLD")?;
        }
        next.require_open_box_otp_above_minor = v;
    }
    if let Some(v) = input.require_qc_before_refund {
        next.require_qc_before_refund = v;
    }
    if let Some(v) = input.require_pack_photo {
        next.require_pack_photo = v;
    }
    if let Some(v) = input.cod_refund_mode {
        next.cod_refund_mode = v;
    }
    if let Some(v) = input.remorse_restocking_fee_minor {
        next.remorse_restocking_fee_minor =
            validate_non_negative_minor(v, "INVALID_RESTOCKING_FEE")?;
    }
    if let Some(v) = input.exchange_bonus_bps {
        if !(0..=10_000).contains(&v) {
            return Err(EngineError::Validation {
                code: "INVALID_EXCHANGE_BONUS_BPS",
                message: "exchange_bonus_bps must be within 0..=10000".to_string(),
            });
        }
        next.exchange_bonus_bps = v;
    }
    if let Some(v) = input.max_returns_per_customer_30d {
        if !(0..=1_000).contains(&v) {
            return Err(EngineError::Validation {
                code: "INVALID_SERIAL_RETURN_LIMIT",
                message: "max_returns_per_customer_30d must be within 0..=1000".to_string(),
            });
        }
        next.max_returns_per_customer_30d = v;
    }
    if let Some(v) = input.rto_shield_enabled {
        next.rto_shield_enabled = v;
    }
    if let Some(v) = input.rto_cod_otp_threshold {
        if !(0..=100).contains(&v) {
            return Err(EngineError::Validation {
                code: "INVALID_RTO_THRESHOLD",
                message: "rto_cod_otp_threshold must be 0..=100".to_string(),
            });
        }
        next.rto_cod_otp_threshold = v;
    }
    if let Some(v) = input.rto_hide_cod_threshold {
        if !(0..=100).contains(&v) {
            return Err(EngineError::Validation {
                code: "INVALID_RTO_THRESHOLD",
                message: "rto_hide_cod_threshold must be 0..=100".to_string(),
            });
        }
        next.rto_hide_cod_threshold = v;
    }
    if let Some(v) = input.rto_cod_surcharge_minor {
        next.rto_cod_surcharge_minor = validate_non_negative_minor(v, "INVALID_COD_SURCHARGE")?;
    }
    if let Some(v) = input.allow_multiple_po {
        next.allow_multiple_po = v;
    }
    next.updated_at_ms = now_ms;
    Ok(next)
}
