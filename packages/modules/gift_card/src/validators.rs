//! Validation & India GST Sec 12(4) MPV/SPV tax-offset computation for `storeos-gift-card`.

use crate::crypto_codes::normalize_prefix;
use crate::errors::val_err;
use crate::inputs::UpdateGiftCardPolicyInput;
use crate::models::{GiftCardDto, GiftCardPolicyDto, GiftCardVoucherKind};
use crate::models_ops::{SpvLineTaxOffsetDto, SpvOrderTaxOffsetDto};
use storeos_kernel::types::{EngineError, Paise};
use storeos_mod_common::validators::{require_non_empty, validate_clean_metadata};
use storeos_tax::models_gst::GstMode;
use storeos_tax::models_gst_inputs::GstInvoiceLineInput;

pub const MAX_BATCH_QTY: i64 = 500;

pub fn validate_spv_gst_fields(
    policy: &GiftCardPolicyDto,
    voucher_kind: GiftCardVoucherKind,
    spv_hsn_sac: Option<&str>,
    spv_gst_rate_ppm: i64,
    spv_cess_ppm: i64,
) -> Result<(Option<String>, i64, i64), EngineError> {
    if !(0..=400_000).contains(&spv_gst_rate_ppm) || !(0..=400_000).contains(&spv_cess_ppm) {
        return Err(val_err(
            "INVALID_SPV_GST_RATE",
            "SPV GST and cess rates must be in 0..=400000 ppm",
        ));
    }
    match voucher_kind {
        GiftCardVoucherKind::Mpv => {
            if !policy.allow_mpv_zero_gst {
                return Err(val_err("MPV_DISABLED", "MPV gift cards are disabled by shop policy"));
            }
            if spv_hsn_sac.is_some() || spv_gst_rate_ppm != 0 || spv_cess_ppm != 0 {
                return Err(val_err(
                    "MPV_CANNOT_HAVE_SPV_TAX",
                    "MPV (Multi-Purpose Voucher) under CGST Sec 12(4) is taxed on redemption, not issuance",
                ));
            }
            Ok((None, 0, 0))
        }
        GiftCardVoucherKind::Spv => {
            if !policy.allow_spv {
                return Err(val_err("SPV_DISABLED", "SPV gift cards are disabled by shop policy"));
            }
            let hsn_raw = spv_hsn_sac.ok_or_else(|| {
                val_err("MISSING_SPV_HSN_SAC", "SPV voucher requires spv_hsn_sac")
            })?;
            let clean = hsn_raw.trim();
            if !(4..=8).contains(&clean.len()) || !clean.bytes().all(|b| b.is_ascii_digit()) {
                return Err(val_err(
                    "INVALID_SPV_HSN_SAC",
                    "SPV HSN/SAC must be 4..=8 numeric digits",
                ));
            }
            Ok((Some(clean.to_string()), spv_gst_rate_ppm, spv_cess_ppm))
        }
    }
}

/// Validates COD blocking rule when cart contains one or more digital gift cards.
pub fn validate_cart_allows_cod_with_gift_card_items(
    policy: &GiftCardPolicyDto,
    cart_has_digital_gift_card_item: bool,
    is_cod_payment: bool,
) -> Result<(), EngineError> {
    if cart_has_digital_gift_card_item && is_cod_payment && !policy.allow_cod_for_digital_gift_card {
        return Err(val_err(
            "COD_BLOCKED_FOR_DIGITAL_GIFT_CARD",
            "Cash-on-Delivery is blocked for carts containing digital gift cards; prepaid payment required",
        ));
    }
    Ok(())
}

/// Computes exact `spv_pretaxed_offset_minor` per eligible line when redeeming an India GST SPV voucher.
/// Prevents double output GST reporting in GSTR-1 (`CGST Sec 12(4)`).
pub fn compute_spv_gst_offsets_for_lines(
    card: &GiftCardDto,
    card_spend_minor: i64,
    invoice_lines: &[GstInvoiceLineInput],
) -> Result<SpvOrderTaxOffsetDto, EngineError> {
    compute_spv_gst_offsets_with_mode(card, card_spend_minor, invoice_lines, GstMode::MrpInclusive)
}

fn mul_ppm_half_up_minor(base: i64, ppm: i64) -> Result<i64, EngineError> {
    let prod = i128::from(base).checked_mul(i128::from(ppm)).ok_or(EngineError::MathOverflow)?;
    let rounded = (prod + 500_000) / 1_000_000;
    i64::try_from(rounded).map_err(|_| EngineError::MathOverflow)
}

pub fn compute_spv_gst_offsets_with_mode(
    card: &GiftCardDto,
    card_spend_minor: i64,
    invoice_lines: &[GstInvoiceLineInput],
    gst_mode: GstMode,
) -> Result<SpvOrderTaxOffsetDto, EngineError> {
    if card_spend_minor <= 0 {
        return Err(val_err("INVALID_SPV_SPEND", "SPV spend amount must be > 0"));
    }
    Paise(card_spend_minor).validate_d1_safe()?;
    if card.voucher_kind != GiftCardVoucherKind::Spv {
        return Ok(SpvOrderTaxOffsetDto {
            total_offset_applied_minor: 0,
            unapplied_remainder_minor: 0,
            line_offsets: Vec::new(),
        });
    }
    let Some(ref card_hsn) = card.spv_hsn_sac else {
        return Err(val_err("CORRUPT_SPV_HSN", "SPV card missing spv_hsn_sac"));
    };

    let mut remaining_spv = card_spend_minor;
    let mut offsets = Vec::new();
    let mut total_applied = 0_i64;

    for line in invoice_lines {
        if remaining_spv <= 0 {
            break;
        }
        if line.is_exempt_or_nil {
            continue;
        }
        let line_hsn = line.hsn_code.trim();
        let hsn_matches = line_hsn == card_hsn.as_str()
            || (card_hsn.len() >= 4 && line_hsn.starts_with(card_hsn.as_str()));
        if !hsn_matches
            || line.gst_rate_ppm != card.spv_gst_rate_ppm
            || line.cess_ppm != card.spv_cess_ppm
        {
            continue;
        }
        let gross = line
            .unit_price_minor
            .checked_mul(line.qty)
            .and_then(|v| v.checked_sub(line.discount_minor))
            .ok_or(EngineError::MathOverflow)?;
        let inclusive_cap = if gst_mode == GstMode::ExclusiveB2B {
            let g = mul_ppm_half_up_minor(gross, line.gst_rate_ppm)?;
            let c = mul_ppm_half_up_minor(gross, line.cess_ppm)?;
            gross
                .checked_add(g)
                .and_then(|v| v.checked_add(c))
                .ok_or(EngineError::MathOverflow)?
        } else {
            gross
        };
        let room = inclusive_cap
            .checked_sub(line.spv_pretaxed_offset_minor)
            .ok_or(EngineError::MathOverflow)?
            .max(0);
        if room == 0 {
            continue;
        }
        let take = remaining_spv.min(room);
        remaining_spv -= take;
        total_applied = total_applied.checked_add(take).ok_or(EngineError::MathOverflow)?;
        offsets.push(SpvLineTaxOffsetDto {
            source_line_id: line.source_line_id.clone(),
            hsn_code: line.hsn_code.clone(),
            spv_pretaxed_offset_minor: take,
        });
    }

    Ok(SpvOrderTaxOffsetDto {
        total_offset_applied_minor: total_applied,
        unapplied_remainder_minor: remaining_spv,
        line_offsets: offsets,
    })
}

pub fn merge_policy_updates(
    mut p: GiftCardPolicyDto,
    inp: UpdateGiftCardPolicyInput,
    now_ms: i64,
) -> Result<GiftCardPolicyDto, EngineError> {
    if let Some(v) = inp.allow_mpv_zero_gst { p.allow_mpv_zero_gst = v; }
    if let Some(v) = inp.allow_spv { p.allow_spv = v; }
    if let Some(v) = inp.allow_cod_for_digital_gift_card { p.allow_cod_for_digital_gift_card = v; }
    if let Some(v) = inp.require_pin_for_storefront_redeem { p.require_pin_for_storefront_redeem = v; }
    if let Some(v) = inp.max_failed_pin_attempts {
        if !(1..=20).contains(&v) {
            return Err(val_err("INVALID_PIN_MAX_ATTEMPTS", "max_failed_pin_attempts must be 1..=20"));
        }
        p.max_failed_pin_attempts = v;
    }
    if let Some(v) = inp.base_lockout_ms {
        if !(1_000..=3_600_000).contains(&v) {
            return Err(val_err("INVALID_LOCKOUT_MS", "base_lockout_ms must be 1000..=3600000"));
        }
        p.base_lockout_ms = v;
    }
    if let Some(v) = inp.hold_ttl_ms {
        if !(60_000..=86_400_000).contains(&v) {
            return Err(val_err("INVALID_HOLD_TTL", "hold_ttl_ms must be 60s..=24h"));
        }
        p.hold_ttl_ms = v;
    }
    if let Some(exp) = inp.default_expiry_days {
        if let Some(days) = exp
            && !(1..=3650).contains(&days)
        {
            return Err(val_err("INVALID_EXPIRY_DAYS", "default_expiry_days must be 1..=3650"));
        }
        p.default_expiry_days = exp;
    }
    if let Some(v) = inp.reactivate_expired_on_refund { p.reactivate_expired_on_refund = v; }
    if let Some(v) = inp.refund_expiry_grace_days {
        if !(0..=3650).contains(&v) {
            return Err(val_err("INVALID_GRACE_DAYS", "refund_expiry_grace_days must be 0..=3650"));
        }
        p.refund_expiry_grace_days = v;
    }
    if let Some(v) = inp.allow_stacking { p.allow_stacking = v; }
    if let Some(v) = inp.max_cards_per_checkout {
        if !(1..=50).contains(&v) {
            return Err(val_err("INVALID_MAX_CARDS", "max_cards_per_checkout must be 1..=50"));
        }
        p.max_cards_per_checkout = v;
    }
    if let Some(v) = inp.allow_store_credit_claim { p.allow_store_credit_claim = v; }
    if let Some(v) = inp.allow_guest_bearer_redeem { p.allow_guest_bearer_redeem = v; }
    if let Some(ref pfx) = inp.default_code_prefix {
        p.default_code_prefix = normalize_prefix(pfx)?;
    }
    if let Some(v) = inp.default_code_segments {
        if !(2..=6).contains(&v) {
            return Err(val_err("INVALID_SEGMENTS", "default_code_segments must be 2..=6"));
        }
        p.default_code_segments = v;
    }
    if let Some(v) = inp.default_segment_len {
        if !(3..=6).contains(&v) {
            return Err(val_err("INVALID_SEGMENT_LEN", "default_segment_len must be 3..=6"));
        }
        p.default_segment_len = v;
    }
    p.updated_at_ms = now_ms;
    Ok(p)
}

pub fn validate_hex_color(raw: &str, field: &str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_uppercase();
    let hex_part = clean.strip_prefix('#').unwrap_or("");
    if (hex_part.len() != 6 && hex_part.len() != 8)
        || !hex_part.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(val_err(
            "INVALID_DESIGN_COLOR",
            format!("{field} must be #RRGGBB or #RRGGBBAA hex color"),
        ));
    }
    Ok(clean)
}

pub fn validate_clean_meta_and_text(
    meta: &serde_json::Map<String, serde_json::Value>,
    code: &'static str,
    title: &str,
    field: &str,
    max_len: usize,
) -> Result<(String, String), EngineError> {
    let _ = validate_clean_metadata(meta, code)?;
    let clean = require_non_empty(title, "INVALID_TEXT", field, max_len)?;
    let json = serde_json::to_string(meta)
        .map_err(|e| EngineError::Permanent(format!("Failed to encode metadata: {e}")))?;
    Ok((clean, json))
}
