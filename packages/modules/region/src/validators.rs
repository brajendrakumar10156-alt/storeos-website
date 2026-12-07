//! Strict validation helpers for `storeos-region`: ISO-3166 country verification,
//! metadata secret/PCI/SSRF protection, provider ID sanitization, and market priority scoring.

use crate::countries_catalog::find_country_seed;
use crate::models::CountryPriorityTier;
use serde_json::{Map, Value};
use std::collections::HashSet;
use storeos_kernel::types::EngineError;
use storeos_mod_common::{require_non_empty, validate_clean_metadata};

pub const MAX_REGION_NAME_LEN: usize = 100;
pub const MAX_COUNTRIES_PER_REGION: usize = 250;
pub const MAX_PROVIDERS_PER_REGION: usize = 40;

pub fn normalize_region_name(raw: &str) -> Result<String, EngineError> {
    require_non_empty(
        raw,
        "INVALID_REGION_NAME",
        "Region name",
        MAX_REGION_NAME_LEN,
    )
}

pub fn validate_region_metadata(meta: &Map<String, Value>) -> Result<Value, EngineError> {
    validate_clean_metadata(meta, "REGION_METADATA_SECRET_FORBIDDEN")
}

/// Normalizes and validates ISO-3166-1 alpha-2 country codes against the compiled 250-country catalog,
/// rejecting unknown codes and duplicate codes within the same batch.
pub fn validate_country_codes(raw: &[String]) -> Result<Vec<String>, EngineError> {
    if raw.len() > MAX_COUNTRIES_PER_REGION {
        return Err(EngineError::Validation {
            code: "TOO_MANY_COUNTRIES",
            message: format!("Region cannot contain more than {MAX_COUNTRIES_PER_REGION} countries"),
        });
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut seen = HashSet::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        let seed = find_country_seed(trimmed).ok_or_else(|| EngineError::Validation {
            code: "INVALID_COUNTRY_CODE",
            message: format!("Countries with codes: \"{trimmed}\" do not exist"),
        })?;
        if !seen.insert(seed.iso_2) {
            return Err(EngineError::Validation {
                code: "DUPLICATE_COUNTRY_CODE",
                message: format!("Countries with codes: \"{}\" are duplicated in request", seed.iso_2),
            });
        }
        out.push(seed.iso_2.to_string());
    }
    Ok(out)
}

/// Validates and deduplicates payment or fulfillment provider IDs (`pp_*`, `razorpay`, `delhivery`, etc.).
pub fn sanitize_provider_ids(
    raw: &[String],
    error_code: &'static str,
) -> Result<Vec<String>, EngineError> {
    if raw.len() > MAX_PROVIDERS_PER_REGION {
        return Err(EngineError::Validation {
            code: error_code,
            message: format!("Provider count cannot exceed {MAX_PROVIDERS_PER_REGION}"),
        });
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut seen = HashSet::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty()
            || trimmed.len() > 80
            || !trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(EngineError::Validation {
                code: error_code,
                message: format!("Invalid provider identifier '{item}'"),
            });
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

/// Computes highest-priority market tier & numeric rank among assigned countries (`India -> Bangladesh -> Nepal/Pakistan/South Asia/GCC -> International`).
pub fn derive_region_priority(countries_iso2: &[String]) -> (CountryPriorityTier, u16) {
    let mut best_tier = CountryPriorityTier::International;
    let mut best_rank = 1000_u16;
    for code in countries_iso2 {
        if let Some(seed) = find_country_seed(code)
            && seed.priority_rank < best_rank
        {
            best_rank = seed.priority_rank;
            best_tier = seed.market_tier;
        }
    }
    (best_tier, best_rank)
}
