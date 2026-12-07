//! Tax, GST Rule 46(b), HSN/SAC, pincode, provider slug & PII masking validators (`storeos-tax`).

use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::{require_non_empty, validate_clean_metadata};
use storeos_region::{find_country_seed, normalize_opt_gst_state_code_with_foreign};

pub const PPM_DENOM: i64 = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HsnClassification {
    pub code: String,
    pub is_service: bool,
}

pub fn validate_rate_ppm(rate_ppm: i64) -> Result<i64, EngineError> {
    if !(0..=PPM_DENOM).contains(&rate_ppm) {
        return Err(EngineError::Validation {
            code: "INVALID_TAX_RATE_PPM",
            message: "Tax rate_ppm must lie in 0..=1_000_000".to_string(),
        });
    }
    Ok(rate_ppm)
}

pub fn validate_country_iso2(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    let seed = find_country_seed(clean).ok_or_else(|| EngineError::Validation {
        code: "INVALID_COUNTRY_CODE",
        message: format!("Unknown ISO-3166 country code '{clean}'"),
    })?;
    Ok(seed.iso_2.to_string())
}

pub fn normalize_opt_province(
    country_code: &str,
    raw: Option<&str>,
    allow_foreign_96: bool,
) -> Result<Option<String>, EngineError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if country_code.eq_ignore_ascii_case("IN") {
        return normalize_opt_gst_state_code_with_foreign(Some(val), allow_foreign_96);
    }
    let up = require_non_empty(val, "INVALID_PROVINCE_CODE", "Province code", 32)?;
    Ok(Some(up.to_ascii_uppercase()))
}

/// Validates Indian GST Rule 46(b) invoice / credit note number (`1..=16` chars, `[A-Za-z0-9-/]`).
pub fn validate_doc_number_rule46b(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 16
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'/'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_GST_DOC_NUMBER",
            message: "GST document number must be 1..=16 ASCII characters ([A-Za-z0-9-/])"
                .to_string(),
        });
    }
    Ok(trimmed.to_string())
}

/// Enforces statutory 4, 6, or 8 numeric digits for HSN/SAC (`99*` classified as Service).
pub fn validate_gst_hsn_sac(raw: &str) -> Result<HsnClassification, EngineError> {
    let clean = raw.trim();
    if !matches!(clean.len(), 4 | 6 | 8) || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_HSN_SAC_CODE",
            message: "HSN/SAC code must be exactly 4, 6, or 8 digits".to_string(),
        });
    }
    Ok(HsnClassification {
        code: clean.to_string(),
        is_service: clean.starts_with("99"),
    })
}

pub fn validate_provider_slug(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.contains("..")
        || trimmed.contains('/')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b':'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_TAX_PROVIDER_ID",
            message: "Provider ID must match 1..=64 safe lowercase chars ([a-z0-9_:-])".to_string(),
        });
    }
    Ok(trimmed.to_string())
}

pub fn validate_pincode_6(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    let ok_range = clean
        .parse::<u32>()
        .is_ok_and(|num| (100_000..=999_999).contains(&num));
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) || !ok_range {
        return Err(EngineError::Validation {
            code: "INVALID_PINCODE",
            message: "Pincode must be a 6-digit value within 100000..=999999".to_string(),
        });
    }
    Ok(clean.to_string())
}

pub fn validate_uqc(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_uppercase();
    if !(2..=8).contains(&clean.len()) || !clean.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(EngineError::Validation {
            code: "INVALID_UQC",
            message: "Unit quantity code (UQC) must be 2..=8 uppercase ASCII letters".to_string(),
        });
    }
    Ok(clean)
}

pub fn validate_fiscal_year(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    let bytes = clean.as_bytes();
    let valid_fmt = clean.len() == 7
        && bytes.get(4) == Some(&b'-')
        && bytes.iter().enumerate().all(|(idx, b)| idx == 4 || b.is_ascii_digit());
    if !valid_fmt {
        return Err(EngineError::Validation {
            code: "INVALID_FISCAL_YEAR",
            message: "Fiscal year must match YYYY-YY (e.g. 2025-26)".to_string(),
        });
    }
    Ok(clean.to_string())
}

pub fn validate_yyyymm(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_PERIOD_YYYYMM",
            message: "Period must match YYYYMM".to_string(),
        });
    }
    let month: u32 = clean
        .get(4..6)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_PERIOD_YYYYMM",
            message: "Invalid month in period YYYYMM".to_string(),
        })?;
    if !(1..=12).contains(&month) {
        return Err(EngineError::Validation {
            code: "INVALID_PERIOD_YYYYMM",
            message: "Month in period YYYYMM must be 01..=12".to_string(),
        });
    }
    Ok(clean.to_string())
}

pub fn validate_tax_metadata(meta: &Map<String, Value>) -> Result<Value, EngineError> {
    validate_clean_metadata(meta, "TAX_METADATA_SECRET_FORBIDDEN")
}

/// Masks sensitive taxpayer/VAT identifiers preserving only 2 leading and 2 trailing chars.
pub fn mask_tax_identifier(raw: &str) -> String {
    let clean = raw.trim();
    let chars: Vec<char> = clean.chars().collect();
    let len = chars.len();
    if len <= 4 {
        return "*".repeat(len);
    }
    let prefix: String = chars.iter().take(2).copied().collect();
    let suffix: String = chars.iter().skip(len - 2).copied().collect();
    format!("{prefix}{}{suffix}", "*".repeat(len - 4))
}

pub fn validate_pan_number(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_uppercase();
    let valid = clean.len() == 10
        && clean.bytes().enumerate().all(|(idx, b)| match idx {
            0..=4 | 9 => b.is_ascii_uppercase(),
            5..=8 => b.is_ascii_digit(),
            _ => false,
        });
    if !valid {
        return Err(EngineError::Validation {
            code: "INVALID_PAN_NUMBER",
            message: "PAN must match AAAAA9999A format".to_string(),
        });
    }
    Ok(clean)
}
