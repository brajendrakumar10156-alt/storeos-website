//! Fee rule, tax-party GSTIN/state, PAN & LDC FY validators extracted from `validators.rs`.

use crate::inputs::UpsertPlatformFeeRuleInput;
use crate::models::{PlatformFeeMode, PlatformFeeScope};
use crate::validators::validate_gst_rate_bps;
use storeos_kernel::types::EngineError;
use storeos_region::validate_gstin_15_mod36;
use storeos_tax::validators::{
    normalize_opt_province, validate_country_iso2, validate_fiscal_year, validate_pan_number,
};

pub fn validate_fee_rule_input(input: &UpsertPlatformFeeRuleInput) -> Result<(), EngineError> {
    if matches!(input.scope_kind, PlatformFeeScope::TenantGateway)
        && (input.shop_id.is_none() || input.gateway_id.as_deref().unwrap_or("").trim().is_empty())
    {
        return Err(EngineError::Validation {
            code: "INVALID_FEE_SCOPE",
            message: "TENANT_GATEWAY scope requires shop_id and gateway_id".to_string(),
        });
    }
    if input.fee_bps > 10_000 {
        return Err(EngineError::Validation {
            code: "INVALID_FEE_BPS",
            message: "fee_bps cannot exceed 10000".to_string(),
        });
    }
    input.flat_minor.validate_d1_safe()?;
    if input.flat_minor.0 < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_FLAT_FEE",
            message: "flat_minor cannot be negative".to_string(),
        });
    }
    if matches!(input.fee_mode, PlatformFeeMode::TieredGmv) && input.tiers.is_empty() {
        return Err(EngineError::Validation {
            code: "MISSING_FEE_TIERS",
            message: "TIERED_GMV mode requires non-empty tiers".to_string(),
        });
    }
    validate_gst_rate_bps(input.fee_gst_rate_bps)?;
    Ok(())
}

pub fn validate_tax_party_fields(
    country: &str,
    state_raw: Option<&str>,
    gstin_raw: Option<&str>,
) -> Result<(String, String, Option<String>), EngineError> {
    let clean_country = validate_country_iso2(country)?;
    let allow_96 = !clean_country.eq_ignore_ascii_case("IN");
    let state = normalize_opt_province(&clean_country, state_raw, allow_96)?
        .unwrap_or_else(|| if allow_96 { "96".to_string() } else { "27".to_string() });
    let gstin = match gstin_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let clean = validate_gstin_15_mod36(raw)?;
            if !allow_96 && clean.get(0..2) != Some(state.as_str()) {
                return Err(EngineError::Validation {
                    code: "GSTIN_STATE_MISMATCH",
                    message: format!("buyer_gstin state prefix does not match buyer_state_code '{state}'"),
                });
            }
            Some(clean)
        }
        None => None,
    };
    Ok((clean_country, state, gstin))
}

pub fn validate_opt_pan(raw: Option<&str>) -> Result<(Option<String>, Option<String>), EngineError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            let clean = validate_pan_number(p)?;
            let kind = match clean.as_bytes().get(3).copied() {
                Some(b'C') => "COMPANY",
                Some(b'P') => "INDIVIDUAL",
                Some(b'F') => "FIRM",
                Some(b'H') => "HUF",
                Some(b'T') => "TRUST",
                _ => "OTHER",
            };
            Ok((Some(clean), Some(kind.to_string())))
        }
        None => Ok((None, None)),
    }
}

/// Accepts Indian FY labels in `"YY-YY"` (matching [`storeos_mod_common::compute_india_fy_label`])
/// or `"YYYY-YY"` (validated via [`validate_fiscal_year`]) and normalizes to `"YY-YY"`.
pub fn validate_ldc_fy(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    let short = if clean.len() == 5
        && clean.as_bytes().get(2) == Some(&b'-')
        && clean
            .as_bytes()
            .iter()
            .enumerate()
            .all(|(i, b)| i == 2 || b.is_ascii_digit())
    {
        clean.to_string()
    } else {
        let long = validate_fiscal_year(clean)?;
        long.get(2..7)
            .ok_or(EngineError::Validation {
                code: "INVALID_FISCAL_YEAR",
                message: "Fiscal year must match YY-YY or YYYY-YY (e.g. 26-27 or 2026-27)".into(),
            })?
            .to_string()
    };
    let y1 = short
        .get(0..2)
        .and_then(|s| s.parse::<u8>().ok())
        .ok_or(EngineError::Validation {
            code: "INVALID_FISCAL_YEAR",
            message: "Fiscal year must match YY-YY or YYYY-YY (e.g. 26-27 or 2026-27)".into(),
        })?;
    let y2 = short
        .get(3..5)
        .and_then(|s| s.parse::<u8>().ok())
        .ok_or(EngineError::Validation {
            code: "INVALID_FISCAL_YEAR",
            message: "Fiscal year must match YY-YY or YYYY-YY (e.g. 26-27 or 2026-27)".into(),
        })?;
    if (y1 + 1) % 100 != y2 {
        return Err(EngineError::Validation {
            code: "INVALID_FISCAL_YEAR",
            message: "Fiscal year end must equal start year + 1 (e.g. 26-27)".into(),
        });
    }
    Ok(short)
}
