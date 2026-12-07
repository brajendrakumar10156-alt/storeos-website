//! Domain validation, salted SHA-256 tokens, constant-time verification, Admin-panel policy
//! checks (strict login + guest read-only tracking + self-cancel + return QC/video/serial limits),
//! Scan-to-Pack bounds, and B2B PO rules (`storeos-order`).

use crate::inputs::ScanToPackInput;
use crate::models::OrderRecordDto;
use crate::models_ops::{CancelPolicyMode, StoreOrderPolicyDto};
pub use crate::validators_policy::merge_and_validate_policy;
use sha2::{Digest, Sha256};
use std::str::FromStr;
use storeos_kernel::security::hmac::constant_time_eq;
use storeos_kernel::security::sanitize::validate_e164_phone_basic;
use storeos_kernel::types::{Actor, EngineError, Paise, ShopId};
use storeos_mod_common::{
    require_non_empty, sanitize_b2_object_key, validate_email_basic, validate_non_negative_paise,
};

pub const DAY_MS: i64 = 86_400_000;
pub const MAX_PACK_WEIGHT_GRAMS: i64 = 500_000;
pub const MAX_ORDER_LINES: usize = 100;

/// Generic enum parser eliminating boilerplate `match` arms across decoders and validators.
pub fn parse_enum<T: FromStr>(
    raw: &str,
    code: &'static str,
    label: &str,
) -> Result<T, EngineError> {
    raw.trim()
        .parse::<T>()
        .map_err(|_| EngineError::Validation {
            code,
            message: format!("Invalid {label}: '{}'", raw.trim()),
        })
}

/// Zero-PII tenant-salted SHA-256 hex digest for tokens and phone RTO hashes.
pub fn shop_salted_sha256(shop_id: &ShopId, purpose: &str, secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(shop_id.as_str().as_bytes());
    hasher.update(b":");
    hasher.update(purpose.as_bytes());
    hasher.update(b":");
    hasher.update(secret.trim().as_bytes());
    hex::encode(hasher.finalize())
}

/// Constant-time token verification against stored SHA-256 hex digest.
pub fn verify_shop_salted_token(
    shop_id: &ShopId,
    purpose: &str,
    candidate_plain: &str,
    stored_sha256: &str,
) -> bool {
    let computed = shop_salted_sha256(shop_id, purpose, candidate_plain);
    constant_time_eq(computed.as_bytes(), stored_sha256.as_bytes())
}

/// Normalizes phone digits for zero-PII global/shop RTO hashing and secondary lookup checks.
pub fn normalize_phone_last10_or_e164(raw: &str) -> Result<(String, String), EngineError> {
    let e164 = validate_e164_phone_basic(raw)?;
    let digits_only: String = e164.chars().filter(char::is_ascii_digit).collect();
    let tail10 = if digits_only.len() >= 10 {
        digits_only
            .get(digits_only.len() - 10..)
            .unwrap_or(&digits_only)
            .to_string()
    } else {
        digits_only
    };
    Ok((e164, tail10))
}

pub fn phone_rto_sha256(shop_id: &ShopId, raw_phone: &str) -> Result<String, EngineError> {
    let (e164, tail10) = normalize_phone_last10_or_e164(raw_phone)?;
    let canonical = if tail10.len() == 10 && e164.starts_with("+91") {
        format!("+91{tail10}")
    } else {
        e164
    };
    Ok(shop_salted_sha256(shop_id, "rto_phone_v2", &canonical))
}

pub fn validate_raw_token(
    raw: &str,
    code: &'static str,
    label: &str,
) -> Result<String, EngineError> {
    let clean = require_non_empty(raw, code, label, 160)?;
    if clean.len() < 8 {
        return Err(EngineError::Validation {
            code,
            message: format!("{label} must be at least 8 characters"),
        });
    }
    Ok(clean)
}

pub fn validate_non_negative_minor(amount: i64, code: &'static str) -> Result<i64, EngineError> {
    validate_non_negative_paise(Paise(amount), code)?;
    Paise(amount).validate_d1_safe()?;
    Ok(amount)
}

/// Verifies storefront buyer checkout login policy (default: strict login required).
pub fn ensure_checkout_login_policy(
    actor: &Actor,
    policy: &StoreOrderPolicyDto,
) -> Result<(), EngineError> {
    if let Actor::PublishableStorefront { customer_id, .. } = actor
        && policy.require_login_for_checkout
        && customer_id.is_none()
    {
        return Err(EngineError::Forbidden {
            resource: "store_order".to_string(),
            operation: "login_required_to_place_order".to_string(),
        });
    }
    Ok(())
}

/// Verifies guest tracking token + expiry window + secondary email/phone match (never bare UUID!).
pub fn verify_guest_order_tracking_access(
    order: &OrderRecordDto,
    stored_token_sha256: Option<&str>,
    candidate_token: &str,
    email: Option<&str>,
    phone: Option<&str>,
    now_ms: i64,
) -> Result<(), EngineError> {
    let clean_tok = validate_raw_token(candidate_token, "INVALID_GUEST_TOKEN", "Guest token")?;
    let Some(stored) = stored_token_sha256 else {
        return Err(EngineError::Forbidden {
            resource: "store_order".to_string(),
            operation: "guest_lookup_disabled".to_string(),
        });
    };
    if let Some(exp) = order.guest_lookup_expires_at_ms
        && now_ms > exp
    {
        return Err(EngineError::Forbidden {
            resource: "store_order".to_string(),
            operation: "guest_lookup_expired".to_string(),
        });
    }
    if !verify_shop_salted_token(&order.shop_id, "order_guest", &clean_tok, stored) {
        return Err(EngineError::Forbidden {
            resource: "store_order".to_string(),
            operation: "invalid_guest_token".to_string(),
        });
    }
    let email_ok = match (order.email.as_deref(), email) {
        (Some(ord_em), Some(cand)) => ord_em.trim().eq_ignore_ascii_case(cand.trim()),
        _ => false,
    };
    let phone_ok = match (order.phone.as_deref(), phone) {
        (Some(ord_ph), Some(cand)) => {
            let a = normalize_phone_last10_or_e164(ord_ph).map(|(_, t)| t);
            let b = normalize_phone_last10_or_e164(cand).map(|(_, t)| t);
            matches!((a, b), (Ok(x), Ok(y)) if x == y)
        }
        _ => false,
    };
    if !email_ok && !phone_ok {
        return Err(EngineError::Forbidden {
            resource: "store_order".to_string(),
            operation: "guest_secondary_verification_required".to_string(),
        });
    }
    Ok(())
}

/// Validates customer or guest self-cancel rules against Admin `StoreOrderPolicyDto`.
#[allow(clippy::too_many_arguments)]
pub fn validate_storefront_self_cancel(
    actor: &Actor,
    policy: &StoreOrderPolicyDto,
    order: &OrderRecordDto,
    stored_guest_sha256: Option<&str>,
    guest_token: Option<&str>,
    verification_email: Option<&str>,
    verification_phone: Option<&str>,
    now_ms: i64,
) -> Result<(), EngineError> {
    match actor {
        Actor::PublishableStorefront {
            customer_id: Some(auth_cust),
            ..
        } => {
            if order.customer_id.as_ref() != Some(auth_cust) {
                return Err(EngineError::Forbidden {
                    resource: "store_order".to_string(),
                    operation: "not_order_owner".to_string(),
                });
            }
        }
        Actor::PublishableStorefront {
            customer_id: None, ..
        } => {
            if !policy.allow_guest_cancel {
                return Err(EngineError::Forbidden {
                    resource: "store_order".to_string(),
                    operation: "guest_cancel_disabled_login_required".to_string(),
                });
            }
            let tok = guest_token.unwrap_or_default();
            verify_guest_order_tracking_access(
                order,
                stored_guest_sha256,
                tok,
                verification_email,
                verification_phone,
                now_ms,
            )?;
        }
        _ => return Ok(()),
    }

    match policy.cancel_mode {
        CancelPolicyMode::NeverCancel => Err(EngineError::Forbidden {
            resource: "store_order".to_string(),
            operation: "cancel_disabled_by_store_policy".to_string(),
        }),
        CancelPolicyMode::TimeWindow => {
            let window_ms = policy.cancel_window_mins.saturating_mul(60_000);
            if now_ms.saturating_sub(order.created_at_ms) > window_ms {
                return Err(EngineError::Validation {
                    code: "CANCEL_WINDOW_EXPIRED",
                    message: format!(
                        "Self-cancellation window ({} mins) has expired",
                        policy.cancel_window_mins
                    ),
                });
            }
            Ok(())
        }
        CancelPolicyMode::BeforeShipment => Ok(()),
    }
}

pub fn validate_b2b_po_dates(
    po_number: Option<&str>,
    po_date_ms: Option<i64>,
    ship_until_ms: Option<i64>,
) -> Result<Option<String>, EngineError> {
    let clean_po = match po_number.map(str::trim).filter(|s| !s.is_empty()) {
        Some(po) => Some(require_non_empty(po, "INVALID_PO_NUMBER", "PO number", 64)?),
        None => None,
    };
    if let (Some(po_dt), Some(ship_dt)) = (po_date_ms, ship_until_ms)
        && po_dt > ship_dt
    {
        return Err(EngineError::Validation {
            code: "INVALID_SHIP_UNTIL_DATE",
            message: "po_date_ms cannot be later than ship_until_ms".to_string(),
        });
    }
    Ok(clean_po)
}

pub fn validate_scan_to_pack_inputs(
    req: &ScanToPackInput,
    policy: &StoreOrderPolicyDto,
) -> Result<(String, Option<String>), EngineError> {
    let exp = require_non_empty(&req.expected_barcode, "INVALID_BARCODE", "Expected barcode", 96)?;
    let got = require_non_empty(&req.scanned_barcode, "INVALID_BARCODE", "Scanned barcode", 96)?;
    if !exp.eq_ignore_ascii_case(&got) {
        return Err(EngineError::Validation {
            code: "BARCODE_MISMATCH",
            message: format!("Scanned barcode '{got}' does not match expected '{exp}'"),
        });
    }
    if req.pack_weight_grams <= 0 || req.pack_weight_grams > MAX_PACK_WEIGHT_GRAMS {
        return Err(EngineError::Validation {
            code: "INVALID_PACK_WEIGHT",
            message: format!(
                "Pack weight must be 1..={MAX_PACK_WEIGHT_GRAMS} grams"
            ),
        });
    }
    if req.packed_qty_delta <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_PACK_QTY",
            message: "packed_qty_delta must be positive".to_string(),
        });
    }
    let clean_photo = match req.pack_photo_b2_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) => Some(sanitize_b2_object_key(k)?),
        None if policy.require_pack_photo => {
            return Err(EngineError::Validation {
                code: "PACK_PHOTO_REQUIRED",
                message: "Store policy requires packing verification photo B2 key".to_string(),
            });
        }
        None => None,
    };
    Ok((got, clean_photo))
}

pub fn validate_return_policy_gates(
    policy: &StoreOrderPolicyDto,
    order: &OrderRecordDto,
    unboxing_video_key: Option<&str>,
    now_ms: i64,
) -> Result<Option<String>, EngineError> {
    if !policy.return_enabled {
        return Err(EngineError::Validation {
            code: "RETURNS_DISABLED",
            message: "Returns are currently disabled in store order policy".to_string(),
        });
    }
    let delivered_ref = order.delivered_at_ms.ok_or_else(|| EngineError::Conflict {
        message: "Order must be marked delivered before requesting a return".to_string(),
    })?;
    let max_age_ms = policy.return_window_days.saturating_mul(DAY_MS);
    if policy.return_window_days >= 0 && now_ms.saturating_sub(delivered_ref) > max_age_ms {
        return Err(EngineError::Validation {
            code: "RETURN_WINDOW_EXPIRED",
            message: format!(
                "Return window of {} days after delivery has expired",
                policy.return_window_days
            ),
        });
    }
    match unboxing_video_key.map(str::trim).filter(|s| !s.is_empty()) {
        Some(key) => Ok(Some(sanitize_b2_object_key(key)?)),
        None if policy.require_unboxing_video => Err(EngineError::Validation {
            code: "UNBOXING_VIDEO_REQUIRED",
            message: "Store policy requires unboxing video B2 proof for returns/claims".to_string(),
        }),
        None => Ok(None),
    }
}

pub fn validate_optional_email(raw: Option<String>) -> Result<Option<String>, EngineError> {
    match raw {
        Some(v) if !v.trim().is_empty() => Ok(Some(validate_email_basic(&v, "INVALID_EMAIL")?)),
        _ => Ok(None),
    }
}
