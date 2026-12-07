//! Customer, PAN/GSTIN consistency, India pincode + international ISO address validators.
//! Reuses `storeos_mod_common`, `storeos_kernel::security::sanitize`, `storeos_region`, and `storeos_stock_location`.

use crate::inputs::{RecordConsentInput, UpsertAddressInput};
use crate::models::{AddressKind, GstCategory};
use serde_json::{Map, Value};
use storeos_kernel::security::sanitize::validate_e164_phone_basic;
use storeos_kernel::types::EngineError;
use storeos_mod_common::{
    clean_metadata_map, normalize_optional_clean, require_non_empty, validate_email_basic,
};
use storeos_region::{find_country_seed, lookup_india_state};
use storeos_stock_location::{lookup_india_pincode, validate_gstin_15_mod36};

pub const MAX_ADDRESSES_PER_CUSTOMER: usize = 25;

pub struct ValidatedAddressPayload {
    pub label: Option<String>,
    pub address_kind: AddressKind,
    pub recipient_name: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company: Option<String>,
    pub house: Option<String>,
    pub street: Option<String>,
    pub landmark: Option<String>,
    pub line_1: String,
    pub line_2: Option<String>,
    pub city: Option<String>,
    pub province: Option<String>,
    pub gst_state_code: Option<String>,
    pub postal_code: Option<String>,
    pub country_code: String,
    pub courier_line: String,
    pub is_vague_landmark: bool,
    pub cod_eligible_hint: bool,
    pub phone_e164: Option<String>,
    pub metadata: Map<String, Value>,
    pub metadata_json: String,
}

pub fn normalize_optional_email(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(s) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    Ok(Some(validate_email_basic(s, "INVALID_CUSTOMER_EMAIL")?))
}

pub fn normalize_optional_phone(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(s) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    Ok(Some(validate_e164_phone_basic(s)?))
}

/// Validates 10-character Indian PAN format (`AAAAA9999A`).
pub fn validate_pan_10(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_uppercase();
    let bytes = clean.as_bytes();
    if bytes.len() != 10 {
        return Err(EngineError::Validation {
            code: "INVALID_PAN",
            message: "PAN must be exactly 10 alphanumeric characters".to_string(),
        });
    }
    for (idx, b) in bytes.iter().enumerate() {
        let ok = match idx {
            0..=4 | 9 => b.is_ascii_uppercase(),
            5..=8 => b.is_ascii_digit(),
            _ => false,
        };
        if !ok {
            return Err(EngineError::Validation {
                code: "INVALID_PAN",
                message: format!("Invalid PAN character at position {}", idx + 1),
            });
        }
    }
    Ok(clean)
}

pub type ValidatedGstTriple = (Option<String>, Option<String>, Option<String>);

/// Validates `gst_category`, Mod-36 GSTIN, optional PAN, and cross-checks `GSTIN[2..12] == PAN`.
/// Returns `(clean_gstin, clean_pan, derived_gst_state_tin)`.
pub fn validate_gstin_with_category_and_pan(
    category: GstCategory,
    gstin_opt: Option<&str>,
    pan_opt: Option<&str>,
) -> Result<ValidatedGstTriple, EngineError> {
    let clean_gstin = match gstin_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(validate_gstin_15_mod36(raw)?),
        None => {
            if category.requires_gstin() {
                return Err(EngineError::Validation {
                    code: "GSTIN_REQUIRED_FOR_CATEGORY",
                    message: format!(
                        "GST category '{}' requires a valid 15-character GSTIN",
                        category.as_str()
                    ),
                });
            }
            None
        }
    };

    let explicit_pan = pan_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_pan_10)
        .transpose()?;

    if let Some(ref gstin) = clean_gstin {
        let embedded_pan = gstin.get(2..12).unwrap_or("");
        if let Some(ref pan) = explicit_pan
            && pan != embedded_pan
        {
            return Err(EngineError::Validation {
                code: "GSTIN_PAN_MISMATCH",
                message: format!("PAN '{pan}' does not match PAN segment in GSTIN '{gstin}'"),
            });
        }
        let state_tin = gstin.get(..2).map(ToString::to_string);
        return Ok((Some(gstin.clone()), Some(embedded_pan.to_string()), state_tin));
    }

    Ok((None, explicit_pan, None))
}

pub fn validate_and_format_address(
    input: &UpsertAddressInput,
) -> Result<ValidatedAddressPayload, EngineError> {
    let line_1 = require_non_empty(&input.line_1, "INVALID_ADDRESS_LINE_1", "line_1", 200)?;
    let line_2 = normalize_optional_clean(input.line_2.clone(), "INVALID_ADDRESS_LINE_2", "line_2", 200)?;
    let label = normalize_optional_clean(input.label.clone(), "INVALID_ADDRESS_LABEL", "label", 48)?;
    let recipient_name = normalize_optional_clean(
        input.recipient_name.clone(),
        "INVALID_RECIPIENT",
        "recipient_name",
        120,
    )?;
    let first_name = normalize_optional_clean(input.first_name.clone(), "INVALID_NAME", "first_name", 80)?;
    let last_name = normalize_optional_clean(input.last_name.clone(), "INVALID_NAME", "last_name", 80)?;
    let company = normalize_optional_clean(input.company.clone(), "INVALID_COMPANY", "company", 120)?;
    let house = normalize_optional_clean(input.house.clone(), "INVALID_HOUSE", "house", 80)?;
    let street = normalize_optional_clean(input.street.clone(), "INVALID_STREET", "street", 120)?;
    let landmark = normalize_optional_clean(input.landmark.clone(), "INVALID_LANDMARK", "landmark", 120)?;
    let city = normalize_optional_clean(input.city.clone(), "INVALID_CITY", "city", 80)?;
    let mut province = normalize_optional_clean(input.province.clone(), "INVALID_PROVINCE", "province", 80)?;
    let postal_code = normalize_optional_clean(
        input.postal_code.clone(),
        "INVALID_POSTAL_CODE",
        "postal_code",
        20,
    )?;
    let phone_e164 = normalize_optional_phone(input.phone.as_deref())?;
    let (metadata, metadata_json) = clean_metadata_map(Some(input.metadata.clone()))?;

    let raw_country = input.country_code.as_deref().unwrap_or("IN").trim();
    let seed = find_country_seed(raw_country).ok_or_else(|| EngineError::Validation {
        code: "INVALID_COUNTRY_CODE",
        message: format!("Unknown ISO-3166 country code '{raw_country}'"),
    })?;
    let country_code = seed.iso_2.to_string();

    let (gst_state_code, cod_eligible_hint, is_vague_landmark, courier_line) =
        if matches!(input.address_kind, AddressKind::IndiaCourier) || country_code == "IN" {
            let pin = postal_code.as_deref().ok_or_else(|| EngineError::Validation {
                code: "INDIA_PINCODE_REQUIRED",
                message: "6-digit postal_code is required for INDIA_COURIER addresses".to_string(),
            })?;
            let pin_info = lookup_india_pincode(pin, &[])?;
            let state_info = lookup_india_state(&pin_info.state_code);
            let derived_gst_state = state_info
                .map(|s| s.gst_tin_code.to_string())
                .unwrap_or_else(|| pin_info.state_code.clone());
            if province.is_none()
                && let Some(st) = state_info
            {
                province = Some(st.name.to_string());
            }
            let vague = is_landmark_vague(landmark.as_deref());
            let mut parts: Vec<String> = Vec::new();
            for p in [
                house.as_deref(),
                street.as_deref(),
                Some(line_1.as_str()),
                line_2.as_deref(),
                landmark.as_deref(),
                city.as_deref(),
                province.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                let t = p.trim();
                if !t.is_empty() && !parts.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                    parts.push(t.to_string());
                }
            }
            parts.push(format!("PIN {}", pin_info.pincode));
            parts.push("India".to_string());
            (
                Some(derived_gst_state),
                pin_info.cod_allowed,
                vague,
                parts.join(", "),
            )
        } else {
            let mut parts = vec![line_1.clone()];
            for p in [line_2.as_deref(), city.as_deref(), province.as_deref(), postal_code.as_deref()]
                .into_iter()
                .flatten()
            {
                let t = p.trim();
                if !t.is_empty() {
                    parts.push(t.to_string());
                }
            }
            parts.push(country_code.clone());
            (None, true, false, parts.join(", "))
        };

    Ok(ValidatedAddressPayload {
        label,
        address_kind: input.address_kind,
        recipient_name,
        first_name,
        last_name,
        company,
        house,
        street,
        landmark,
        line_1,
        line_2,
        city,
        province,
        gst_state_code,
        postal_code,
        country_code,
        courier_line,
        is_vague_landmark,
        cod_eligible_hint,
        phone_e164,
        metadata,
        metadata_json,
    })
}

pub fn validate_consent_input(input: &RecordConsentInput) -> Result<(String, String), EngineError> {
    let ver = require_non_empty(
        &input.policy_version,
        "INVALID_POLICY_VERSION",
        "policy_version",
        32,
    )?;
    let hash = require_non_empty(
        &input.policy_snapshot_hash,
        "INVALID_POLICY_HASH",
        "policy_snapshot_hash",
        128,
    )?;
    Ok((ver, hash))
}

pub fn normalize_locale(raw: Option<&str>) -> Result<String, EngineError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok("en-IN".to_string()),
        Some(loc) if loc.len() <= 16 && loc.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) => {
            Ok(loc.to_string())
        }
        Some(_) => Err(EngineError::Validation {
            code: "INVALID_LOCALE",
            message: "preferred_locale must be 1..=16 safe BCP-47 ASCII chars".to_string(),
        }),
    }
}

fn is_landmark_vague(landmark: Option<&str>) -> bool {
    match landmark.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(val) => {
            let low = val.to_ascii_lowercase();
            val.len() < 4 || matches!(low.as_str(), "na" | "n/a" | "none" | "nil" | "near road" | "main road")
        }
    }
}
