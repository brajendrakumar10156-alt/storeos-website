//! India GST TIN state/UT codes (`01..=38`, `97`), Bangladesh 8 Divisions, Nepal Provinces,
//! and Pakistan Provinces for South Asia regionalization, tax routing, and shipping zones.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndiaStateInfo {
    pub gst_tin_code: &'static str,
    pub iso_3166_2: &'static str,
    pub name: &'static str,
    pub is_union_territory: bool,
    pub special_category_gst: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountrySubdivision {
    pub country_iso2: &'static str,
    pub code: &'static str,
    pub name: &'static str,
}

pub const INDIA_STATES: &[IndiaStateInfo] = &[
    IndiaStateInfo { gst_tin_code: "01", iso_3166_2: "IN-JK", name: "Jammu and Kashmir", is_union_territory: true, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "02", iso_3166_2: "IN-HP", name: "Himachal Pradesh", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "03", iso_3166_2: "IN-PB", name: "Punjab", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "04", iso_3166_2: "IN-CH", name: "Chandigarh", is_union_territory: true, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "05", iso_3166_2: "IN-UK", name: "Uttarakhand", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "06", iso_3166_2: "IN-HR", name: "Haryana", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "07", iso_3166_2: "IN-DL", name: "Delhi", is_union_territory: true, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "08", iso_3166_2: "IN-RJ", name: "Rajasthan", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "09", iso_3166_2: "IN-UP", name: "Uttar Pradesh", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "10", iso_3166_2: "IN-BR", name: "Bihar", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "11", iso_3166_2: "IN-SK", name: "Sikkim", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "12", iso_3166_2: "IN-AR", name: "Arunachal Pradesh", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "13", iso_3166_2: "IN-NL", name: "Nagaland", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "14", iso_3166_2: "IN-MN", name: "Manipur", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "15", iso_3166_2: "IN-MZ", name: "Mizoram", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "16", iso_3166_2: "IN-TR", name: "Tripura", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "17", iso_3166_2: "IN-ML", name: "Meghalaya", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "18", iso_3166_2: "IN-AS", name: "Assam", is_union_territory: false, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "19", iso_3166_2: "IN-WB", name: "West Bengal", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "20", iso_3166_2: "IN-JH", name: "Jharkhand", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "21", iso_3166_2: "IN-OD", name: "Odisha", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "22", iso_3166_2: "IN-CG", name: "Chhattisgarh", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "23", iso_3166_2: "IN-MP", name: "Madhya Pradesh", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "24", iso_3166_2: "IN-GJ", name: "Gujarat", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "25", iso_3166_2: "IN-DD", name: "Daman and Diu (Legacy Pre-Merger)", is_union_territory: true, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "26", iso_3166_2: "IN-DH", name: "Dadra and Nagar Haveli and Daman and Diu", is_union_territory: true, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "27", iso_3166_2: "IN-MH", name: "Maharashtra", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "29", iso_3166_2: "IN-KA", name: "Karnataka", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "30", iso_3166_2: "IN-GA", name: "Goa", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "31", iso_3166_2: "IN-LD", name: "Lakshadweep", is_union_territory: true, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "32", iso_3166_2: "IN-KL", name: "Kerala", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "33", iso_3166_2: "IN-TN", name: "Tamil Nadu", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "34", iso_3166_2: "IN-PY", name: "Puducherry", is_union_territory: true, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "35", iso_3166_2: "IN-AN", name: "Andaman and Nicobar Islands", is_union_territory: true, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "36", iso_3166_2: "IN-TS", name: "Telangana", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "37", iso_3166_2: "IN-AP", name: "Andhra Pradesh", is_union_territory: false, special_category_gst: false },
    IndiaStateInfo { gst_tin_code: "38", iso_3166_2: "IN-LA", name: "Ladakh", is_union_territory: true, special_category_gst: true },
    IndiaStateInfo { gst_tin_code: "97", iso_3166_2: "IN-OT", name: "Other Territory", is_union_territory: true, special_category_gst: false },
];

pub const BANGLADESH_DIVISIONS: &[CountrySubdivision] = &[
    CountrySubdivision { country_iso2: "BD", code: "BD-A", name: "Barishal" },
    CountrySubdivision { country_iso2: "BD", code: "BD-B", name: "Chattogram" },
    CountrySubdivision { country_iso2: "BD", code: "BD-C", name: "Dhaka" },
    CountrySubdivision { country_iso2: "BD", code: "BD-D", name: "Khulna" },
    CountrySubdivision { country_iso2: "BD", code: "BD-E", name: "Rajshahi" },
    CountrySubdivision { country_iso2: "BD", code: "BD-F", name: "Rangpur" },
    CountrySubdivision { country_iso2: "BD", code: "BD-G", name: "Sylhet" },
    CountrySubdivision { country_iso2: "BD", code: "BD-H", name: "Mymensingh" },
];

pub const NEPAL_PROVINCES: &[CountrySubdivision] = &[
    CountrySubdivision { country_iso2: "NP", code: "NP-P1", name: "Koshi" },
    CountrySubdivision { country_iso2: "NP", code: "NP-P2", name: "Madhesh" },
    CountrySubdivision { country_iso2: "NP", code: "NP-P3", name: "Bagmati" },
    CountrySubdivision { country_iso2: "NP", code: "NP-P4", name: "Gandaki" },
    CountrySubdivision { country_iso2: "NP", code: "NP-P5", name: "Lumbini" },
    CountrySubdivision { country_iso2: "NP", code: "NP-P6", name: "Karnali" },
    CountrySubdivision { country_iso2: "NP", code: "NP-P7", name: "Sudurpashchim" },
];

pub const PAKISTAN_PROVINCES: &[CountrySubdivision] = &[
    CountrySubdivision { country_iso2: "PK", code: "PK-IS", name: "Islamabad Capital Territory" },
    CountrySubdivision { country_iso2: "PK", code: "PK-PB", name: "Punjab" },
    CountrySubdivision { country_iso2: "PK", code: "PK-SD", name: "Sindh" },
    CountrySubdivision { country_iso2: "PK", code: "PK-KP", name: "Khyber Pakhtunkhwa" },
    CountrySubdivision { country_iso2: "PK", code: "PK-BA", name: "Balochistan" },
    CountrySubdivision { country_iso2: "PK", code: "PK-GB", name: "Gilgit-Baltistan" },
    CountrySubdivision { country_iso2: "PK", code: "PK-JK", name: "Azad Jammu and Kashmir" },
];

pub fn lookup_india_state(code_or_iso: &str) -> Option<&'static IndiaStateInfo> {
    let clean = code_or_iso.trim();
    INDIA_STATES.iter().find(|s| {
        s.gst_tin_code.eq_ignore_ascii_case(clean) || s.iso_3166_2.eq_ignore_ascii_case(clean)
    })
}

pub fn list_subdivisions_for_country(iso_2: &str) -> &'static [CountrySubdivision] {
    match iso_2.trim().to_ascii_uppercase().as_str() {
        "BD" => BANGLADESH_DIVISIONS,
        "NP" => NEPAL_PROVINCES,
        "PK" => PAKISTAN_PROVINCES,
        _ => &[],
    }
}

const GSTIN_CHARSET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Normalizes an Indian GST state TIN/ISO code (`01..=38`, `97`), optionally allowing `96` (Foreign Country).
pub fn normalize_opt_gst_state_code_with_foreign(
    raw: Option<&str>,
    allow_foreign_96: bool,
) -> Result<Option<String>, storeos_kernel::types::EngineError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if allow_foreign_96 && val == "96" {
        return Ok(Some("96".to_string()));
    }
    let info = lookup_india_state(val).ok_or_else(|| storeos_kernel::types::EngineError::Validation {
        code: "INVALID_INDIA_STATE_CODE",
        message: format!("Unknown Indian GST state TIN/ISO code '{val}'"),
    })?;
    Ok(Some(info.gst_tin_code.to_string()))
}

/// Validates 15-character Indian GSTIN format + Mod-36 checksum without slice indexing.
pub fn validate_gstin_15_mod36(raw: &str) -> Result<String, storeos_kernel::types::EngineError> {
    use storeos_kernel::types::EngineError;

    let clean = raw.trim().to_ascii_uppercase();
    let bytes = clean.as_bytes();
    if bytes.len() != 15 {
        return Err(EngineError::Validation {
            code: "INVALID_GSTIN",
            message: "GSTIN must be exactly 15 characters".to_string(),
        });
    }
    let state_part = clean.get(..2).unwrap_or("");
    if lookup_india_state(state_part).is_none() {
        return Err(EngineError::Validation {
            code: "INVALID_GSTIN_STATE",
            message: format!("GSTIN state prefix '{state_part}' is not a valid Indian TIN code"),
        });
    }
    if bytes.get(13) != Some(&b'Z') {
        return Err(EngineError::Validation {
            code: "INVALID_GSTIN",
            message: "GSTIN 14th character must be 'Z'".to_string(),
        });
    }
    for (idx, b) in bytes.iter().enumerate() {
        let valid_pos = match idx {
            0..=1 | 7..=10 => b.is_ascii_digit(),
            2..=6 | 11 => b.is_ascii_uppercase(),
            12 => b.is_ascii_digit() || b.is_ascii_uppercase(),
            13 => *b == b'Z',
            14 => b.is_ascii_alphanumeric(),
            _ => false,
        };
        if !valid_pos {
            return Err(EngineError::Validation {
                code: "INVALID_GSTIN",
                message: format!("GSTIN character at position {} is invalid", idx + 1),
            });
        }
    }

    let mut sum: u32 = 0;
    for (idx, b) in bytes.iter().take(14).enumerate() {
        let code_val = GSTIN_CHARSET
            .iter()
            .position(|c| c == b)
            .ok_or_else(|| EngineError::Validation {
                code: "INVALID_GSTIN",
                message: "GSTIN contains disallowed character".to_string(),
            })?;
        let factor = if idx % 2 == 0 { 1_u32 } else { 2_u32 };
        let product = u32::try_from(code_val)
            .map_err(|_| EngineError::MathOverflow)?
            .saturating_mul(factor);
        sum = sum.saturating_add((product / 36).saturating_add(product % 36));
    }
    let expected_idx = usize::try_from((36 - (sum % 36)) % 36).unwrap_or(0);
    let expected_char = GSTIN_CHARSET.get(expected_idx).copied().unwrap_or(b'0');
    if bytes.get(14).copied() != Some(expected_char) {
        return Err(EngineError::Validation {
            code: "INVALID_GSTIN_CHECKSUM",
            message: "GSTIN Mod-36 check digit failed".to_string(),
        });
    }
    Ok(clean)
}

/// Derives validated 10-character PAN (`gstin[2..12]`) from a canonical Indian GSTIN.
pub fn extract_pan_from_gstin(gstin: &str) -> Result<String, storeos_kernel::types::EngineError> {
    let valid = validate_gstin_15_mod36(gstin)?;
    let pan = valid
        .get(2..12)
        .ok_or(storeos_kernel::types::EngineError::Validation {
            code: "INVALID_GSTIN_PAN",
            message: "Failed to extract 10-char PAN from GSTIN".to_string(),
        })?;
    Ok(pan.to_string())
}
