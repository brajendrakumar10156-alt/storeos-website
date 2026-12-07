//! Legal entity (`StoreCompany`) DTOs & input validators (`Company != Store`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, ShopId, StoreCompanyId};
use storeos_mod_common::{clean_metadata_map, require_non_empty, validate_country_iso2_opt};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreCompanyDto {
    pub id: StoreCompanyId,
    pub shop_id: ShopId,
    pub name: String,
    pub code: String,
    pub legal_name: String,
    pub tax_id: Option<String>,
    pub country_code: String,
    pub reporting_currency: CurrencyCode,
    pub address: Map<String, Value>,
    pub fiscal_year_start_month: u8,
    pub fiscal_year_start_day: u8,
    pub has_posted_transactions: bool,
    pub accounts_frozen_before_ms: Option<i64>,
    pub is_active: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreCompanyPublicSummary {
    pub id: StoreCompanyId,
    pub legal_name: String,
    pub tax_id: Option<String>,
    pub country_code: String,
    pub reporting_currency: CurrencyCode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateStoreCompanyInput {
    pub name: String,
    pub code: String,
    pub legal_name: String,
    pub tax_id: Option<String>,
    pub country_code: Option<String>,
    pub reporting_currency: Option<CurrencyCode>,
    #[serde(default)]
    pub address: Map<String, Value>,
    pub fiscal_year_start_month: Option<u8>,
    pub fiscal_year_start_day: Option<u8>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStoreCompanyInput {
    pub expected_version: i64,
    pub name: Option<String>,
    pub code: Option<String>,
    pub legal_name: Option<String>,
    pub tax_id: Option<String>,
    pub country_code: Option<String>,
    pub reporting_currency: Option<CurrencyCode>,
    pub address: Option<Map<String, Value>>,
    pub fiscal_year_start_month: Option<u8>,
    pub fiscal_year_start_day: Option<u8>,
    pub accounts_frozen_before_ms: Option<i64>,
    pub is_active: Option<bool>,
}

pub fn normalize_company_code(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed.is_empty()
        || trimmed.len() > 12
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_COMPANY_CODE",
            message: "Company code must be 1..=12 uppercase alphanumeric characters".to_string(),
        });
    }
    Ok(trimmed)
}

pub fn normalize_country_or_default(raw: Option<&str>) -> Result<String, EngineError> {
    match validate_country_iso2_opt(raw.map(str::to_string))? {
        Some(iso) => Ok(iso),
        None => Ok("IN".to_string()),
    }
}

pub fn validate_fiscal_start(month: u8, day: u8) -> Result<(u8, u8), EngineError> {
    if !(1..=12).contains(&month) || !(1..=28).contains(&day) {
        return Err(EngineError::Validation {
            code: "INVALID_FISCAL_YEAR_START",
            message: "Fiscal year start month must be 1..=12 and day 1..=28".to_string(),
        });
    }
    Ok((month, day))
}

pub fn validate_company_tax_id(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(v) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if v.len() > 32
        || !v
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b' '))
    {
        return Err(EngineError::Validation {
            code: "INVALID_TAX_ID",
            message: "Tax ID must be <= 32 alphanumeric characters".to_string(),
        });
    }
    Ok(Some(v.to_ascii_uppercase()))
}

pub fn sanitize_company_address(addr: &Map<String, Value>) -> Result<String, EngineError> {
    let (_, json) = clean_metadata_map(Some(addr.clone()))?;
    Ok(json)
}

pub fn require_company_name(raw: &str, code: &'static str, label: &str) -> Result<String, EngineError> {
    require_non_empty(raw, code, label, 160)
}
