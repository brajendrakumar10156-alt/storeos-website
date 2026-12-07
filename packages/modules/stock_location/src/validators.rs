//! Input validation, India Mod-36 GSTIN verification (zero slice indexing),
//! origin GST state derivation, metadata secret/PCI checks, and LIKE escaping.

use crate::models::{ServiceZoneRuleInput, StockLocationAddressInput};
use crate::pincode::lookup_india_pincode;
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::{require_non_empty, validate_clean_metadata};
pub use storeos_region::validate_gstin_15_mod36;
use storeos_region::{
    find_country_seed, lookup_india_state, normalize_opt_gst_state_code_with_foreign,
};

pub const MAX_LOCATION_NAME_LEN: usize = 120;
pub const MAX_ADDR_LINE_LEN: usize = 200;

pub fn normalize_location_name(raw: &str) -> Result<String, EngineError> {
    require_non_empty(
        raw,
        "INVALID_LOCATION_NAME",
        "Stock location name",
        MAX_LOCATION_NAME_LEN,
    )
}

pub fn validate_location_metadata(meta: &Map<String, Value>) -> Result<Value, EngineError> {
    validate_clean_metadata(meta, "LOCATION_METADATA_SECRET_FORBIDDEN")
}

pub fn validate_country_iso2(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    let seed = find_country_seed(clean).ok_or_else(|| EngineError::Validation {
        code: "INVALID_COUNTRY_CODE",
        message: format!("Unknown ISO-3166 country code '{clean}'"),
    })?;
    Ok(seed.iso_2.to_string())
}

pub fn validate_dispatch_cutoff_ist(hour: u8) -> Result<u8, EngineError> {
    if hour > 23 {
        return Err(EngineError::Validation {
            code: "INVALID_DISPATCH_CUTOFF_IST",
            message: "Dispatch cutoff hour IST must be within 0..=23".to_string(),
        });
    }
    Ok(hour)
}

pub fn normalize_opt_gst_state_code(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    normalize_opt_gst_state_code_with_foreign(raw, false)
}

pub struct ValidatedAddressFields {
    pub address_1: String,
    pub address_2: Option<String>,
    pub company: Option<String>,
    pub city: Option<String>,
    pub country_code: String,
    pub phone: Option<String>,
    pub postal_code: Option<String>,
    pub province: Option<String>,
    pub gst_state_code: Option<String>,
    pub metadata_json: String,
}

pub fn validate_address_input(
    input: &StockLocationAddressInput,
) -> Result<ValidatedAddressFields, EngineError> {
    let address_1 = require_non_empty(
        &input.address_1,
        "INVALID_LOCATION_ADDRESS",
        "address_1",
        MAX_ADDR_LINE_LEN,
    )?;
    let country_code = validate_country_iso2(&input.country_code)?;
    let address_2 = opt_clean(input.address_2.as_deref(), MAX_ADDR_LINE_LEN, "INVALID_LOCATION_ADDRESS")?;
    let company = opt_clean(input.company.as_deref(), 120, "INVALID_LOCATION_COMPANY")?;
    let city = opt_clean(input.city.as_deref(), 100, "INVALID_LOCATION_CITY")?;
    let phone = opt_clean(input.phone.as_deref(), 32, "INVALID_LOCATION_PHONE")?;
    let province = opt_clean(input.province.as_deref(), 64, "INVALID_LOCATION_PROVINCE")?;
    let postal_code = opt_clean(input.postal_code.as_deref(), 24, "INVALID_POSTAL_CODE")?;

    let mut gst_state_code = normalize_opt_gst_state_code(input.gst_state_code.as_deref())?;
    if country_code == "IN" {
        if let Some(ref pin) = postal_code {
            let pin_info = lookup_india_pincode(pin, &[])?;
            if gst_state_code.is_none() {
                gst_state_code = Some(pin_info.state_code);
            }
        } else if gst_state_code.is_none()
            && let Some(ref prov) = province
            && let Some(st) = lookup_india_state(prov)
        {
            gst_state_code = Some(st.gst_tin_code.to_string());
        }
    }

    let meta_val = validate_location_metadata(&input.metadata)?;
    let metadata_json =
        serde_json::to_string(&meta_val).map_err(|e| EngineError::Permanent(e.to_string()))?;

    Ok(ValidatedAddressFields {
        address_1,
        address_2,
        company,
        city,
        country_code,
        phone,
        postal_code,
        province,
        gst_state_code,
        metadata_json,
    })
}

pub fn validate_service_zone_rule(
    rule: &ServiceZoneRuleInput,
) -> Result<(String, String, Option<String>, u16, u16), EngineError> {
    let country = validate_country_iso2(&rule.country_code)?;
    let prefix = rule.postal_prefix.trim().to_ascii_uppercase();
    if prefix.is_empty()
        || prefix.len() > 16
        || (!prefix.eq("*") && !prefix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_POSTAL_PREFIX",
            message: "Postal prefix must be '*' or 1..=16 alphanumeric/hyphen characters"
                .to_string(),
        });
    }
    let state_code = if country == "IN" {
        normalize_opt_gst_state_code(rule.state_code.as_deref())?
    } else {
        opt_clean(rule.state_code.as_deref(), 32, "INVALID_STATE_CODE")?
    };
    let min_days = rule.estimated_min_days.unwrap_or(2);
    let max_days = rule.estimated_max_days.unwrap_or(5);
    if min_days > max_days || max_days > 90 {
        return Err(EngineError::Validation {
            code: "INVALID_ETA_DAYS",
            message: "Estimated delivery days must satisfy min <= max <= 90".to_string(),
        });
    }
    Ok((country, prefix, state_code, min_days, max_days))
}

pub fn derive_origin_state_code(
    explicit: Option<&str>,
    gstin_branch: Option<&str>,
    addr_state: Option<&str>,
) -> Result<Option<String>, EngineError> {
    if let Some(ex) = normalize_opt_gst_state_code(explicit)? {
        return Ok(Some(ex));
    }
    if let Some(gstin) = gstin_branch
        && let Some(prefix) = gstin.get(..2)
        && let Some(st) = lookup_india_state(prefix)
    {
        return Ok(Some(st.gst_tin_code.to_string()));
    }
    Ok(addr_state.map(ToString::to_string))
}

pub fn escape_like_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn opt_clean(
    raw: Option<&str>,
    max_len: usize,
    code: &'static str,
) -> Result<Option<String>, EngineError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(v) if v.len() > max_len => Err(EngineError::Validation {
            code,
            message: format!("Field exceeds {max_len} characters"),
        }),
        Some(v) => Ok(Some(v.to_string())),
    }
}
