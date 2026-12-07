//! Zero-float GMV transaction fees, proportional refund reversals (`floor`),
//! creator/partner splits & Indian TDS (`194-O`/`194H`/`206AA`) with partial LDC support.

use crate::models::PlatformFeeMode;
use crate::models_ledger::{PlatformFeeTierSlab, PlatformLowerDeductionCertDto};
use storeos_kernel::types::{EngineError, Paise, PlatformLdcId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputedTdsOutcome {
    pub tds_minor: Paise,
    pub ldc_utilized_delta_minor: Paise,
    pub ldc_id: Option<PlatformLdcId>,
}

fn calc_bps_half_up(base_minor: i64, bps: u32) -> Result<i64, EngineError> {
    if base_minor <= 0 || bps == 0 {
        return Ok(0);
    }
    let scaled = i128::from(base_minor)
        .checked_mul(i128::from(bps))
        .and_then(|v| v.checked_add(5_000))
        .and_then(|v| v.checked_div(10_000))
        .ok_or(EngineError::MathOverflow)?;
    i64::try_from(scaled).map_err(|_| EngineError::MathOverflow)
}

#[allow(clippy::too_many_arguments)]
pub fn compute_platform_fee_minor(
    mode: PlatformFeeMode,
    base_minor: Paise,
    qty: i64,
    fee_bps: u32,
    flat_minor: Paise,
    min_fee_minor: Option<Paise>,
    max_fee_minor: Option<Paise>,
    tiers: &[PlatformFeeTierSlab],
) -> Result<Paise, EngineError> {
    if base_minor.0 < 0 || flat_minor.0 < 0 || qty < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_FEE_INPUT",
            message: "base_minor, flat_minor and qty must be non-negative".to_string(),
        });
    }
    if fee_bps > 10_000 {
        return Err(EngineError::Validation {
            code: "INVALID_FEE_BPS",
            message: "fee_bps cannot exceed 10000".to_string(),
        });
    }
    if mode == PlatformFeeMode::None {
        return Ok(Paise::ZERO);
    }

    let raw_fee = match mode {
        PlatformFeeMode::None => 0,
        PlatformFeeMode::PercentBps => calc_bps_half_up(base_minor.0, fee_bps)?,
        PlatformFeeMode::FlatOrder => flat_minor.0,
        PlatformFeeMode::FlatUnit => flat_minor
            .0
            .checked_mul(qty)
            .ok_or(EngineError::MathOverflow)?,
        PlatformFeeMode::TieredGmv => {
            if tiers.is_empty() {
                return Err(EngineError::Validation {
                    code: "MISSING_FEE_TIERS",
                    message: "TieredGmv fee mode requires at least one slab".to_string(),
                });
            }
            let slab = tiers
                .iter()
                .find(|s| s.up_to_minor.is_none_or(|cap| base_minor.0 <= cap))
                .or_else(|| tiers.last())
                .ok_or(EngineError::Validation {
                    code: "MISSING_FEE_TIERS",
                    message: "TieredGmv fee mode requires a matching slab".to_string(),
                })?;
            if slab.fee_bps > 10_000 || slab.flat_minor < 0 {
                return Err(EngineError::Validation {
                    code: "INVALID_FEE_SLAB",
                    message: "Tier slab fee_bps/flat_minor out of bounds".to_string(),
                });
            }
            calc_bps_half_up(base_minor.0, slab.fee_bps)?
                .checked_add(slab.flat_minor)
                .ok_or(EngineError::MathOverflow)?
        }
        PlatformFeeMode::Sum => calc_bps_half_up(base_minor.0, fee_bps)?
            .checked_add(flat_minor.0)
            .ok_or(EngineError::MathOverflow)?,
        PlatformFeeMode::Greater => calc_bps_half_up(base_minor.0, fee_bps)?.max(flat_minor.0),
    };

    let mut bounded = raw_fee;
    if let Some(min_cap) = min_fee_minor {
        bounded = bounded.max(min_cap.0);
    }
    if let Some(max_cap) = max_fee_minor {
        bounded = bounded.min(max_cap.0);
    }
    Ok(Paise(bounded.max(0)))
}

/// Computes floor proportional reversals (`rev_fee`, `rev_share`) for a partial or full refund.
pub fn compute_proportional_reversal(
    orig_fee_minor: i64,
    orig_share_minor: i64,
    refund_amount_minor: i64,
    order_gross_minor: i64,
) -> Result<(i64, i64), EngineError> {
    if refund_amount_minor < 0 || order_gross_minor <= 0 || refund_amount_minor > order_gross_minor {
        return Err(EngineError::Validation {
            code: "INVALID_REVERSAL_AMOUNTS",
            message: "refund_amount_minor must be in 0..=order_gross_minor".to_string(),
        });
    }
    let rev_fee = i128::from(orig_fee_minor)
        .checked_mul(i128::from(refund_amount_minor))
        .and_then(|v| v.checked_div(i128::from(order_gross_minor)))
        .ok_or(EngineError::MathOverflow)?;
    let rev_share = i128::from(orig_share_minor)
        .checked_mul(i128::from(refund_amount_minor))
        .and_then(|v| v.checked_div(i128::from(order_gross_minor)))
        .ok_or(EngineError::MathOverflow)?;
    Ok((
        i64::try_from(rev_fee).map_err(|_| EngineError::MathOverflow)?,
        i64::try_from(rev_share).map_err(|_| EngineError::MathOverflow)?,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn compute_tds_with_ldc(
    gross_payout_minor: Paise,
    fy_cum_before_minor: Paise,
    fy_threshold_minor: Paise,
    has_valid_pan: bool,
    tds_rate_bps: u32,
    no_pan_rate_bps: u32,
    ldc: Option<&PlatformLowerDeductionCertDto>,
    now_ms: i64,
) -> Result<ComputedTdsOutcome, EngineError> {
    if gross_payout_minor.0 <= 0 {
        return Ok(ComputedTdsOutcome {
            tds_minor: Paise::ZERO,
            ldc_utilized_delta_minor: Paise::ZERO,
            ldc_id: None,
        });
    }
    if tds_rate_bps > 10_000 || no_pan_rate_bps > 10_000 {
        return Err(EngineError::Validation {
            code: "INVALID_TDS_BPS",
            message: "TDS rate bps cannot exceed 10000".to_string(),
        });
    }

    // Section 206AA: missing PAN always enforces higher flat rate without LDC or threshold exemption.
    if !has_valid_pan {
        let tds = calc_bps_half_up(gross_payout_minor.0, no_pan_rate_bps)?;
        return Ok(ComputedTdsOutcome {
            tds_minor: Paise(tds),
            ldc_utilized_delta_minor: Paise::ZERO,
            ldc_id: None,
        });
    }

    let cum_after = fy_cum_before_minor
        .0
        .checked_add(gross_payout_minor.0)
        .ok_or(EngineError::MathOverflow)?;
    if cum_after <= fy_threshold_minor.0 {
        return Ok(ComputedTdsOutcome {
            tds_minor: Paise::ZERO,
            ldc_utilized_delta_minor: Paise::ZERO,
            ldc_id: None,
        });
    }
    let taxable_gross = if fy_cum_before_minor.0 >= fy_threshold_minor.0 {
        gross_payout_minor.0
    } else {
        cum_after
            .checked_sub(fy_threshold_minor.0)
            .ok_or(EngineError::MathOverflow)?
    };

    if let Some(cert) = ldc {
        let active_window = now_ms >= cert.valid_from_ms && now_ms <= cert.valid_until_ms;
        let rem_cap = cert.limit_minor.0.saturating_sub(cert.utilized_minor.0);
        if active_window && rem_cap > 0 {
            let ldc_slice = taxable_gross.min(rem_cap);
            let std_slice = taxable_gross.saturating_sub(ldc_slice);
            let tds_ldc = calc_bps_half_up(ldc_slice, cert.concessional_rate_bps)?;
            let tds_std = calc_bps_half_up(std_slice, tds_rate_bps)?;
            let total_tds = tds_ldc
                .checked_add(tds_std)
                .ok_or(EngineError::MathOverflow)?;
            return Ok(ComputedTdsOutcome {
                tds_minor: Paise(total_tds),
                ldc_utilized_delta_minor: Paise(ldc_slice),
                ldc_id: Some(cert.id.clone()),
            });
        }
    }

    let std_tds = calc_bps_half_up(taxable_gross, tds_rate_bps)?;
    Ok(ComputedTdsOutcome {
        tds_minor: Paise(std_tds),
        ldc_utilized_delta_minor: Paise::ZERO,
        ldc_id: None,
    })
}
