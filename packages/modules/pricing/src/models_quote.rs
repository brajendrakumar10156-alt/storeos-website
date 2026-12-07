//! Resolved price quotes, EU Omnibus 30d history, tax-inclusive breakdown, and HMAC quote sealing DTOs.

use crate::models::{PriceListType, PriceSetDto};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CurrencyCode, EngineError, PriceId, PriceListId, PriceSetId, SellerId, VariantId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RulePrecedenceMode {
    /// Specificity mode: PriceList rows ahead of base, highest combined `rules_count` + tier tightness, cheapest tie-break.
    #[default]
    HighestSpecificity,
    /// Priority mode: highest numeric `priority` wins cleanly across tiers.
    PriorityFirst,
    /// Exclusive B2B company/group agreement mode: blocks lower retail fallback when `merge_allowed == false`.
    ExclusiveAgreement,
}

impl RulePrecedenceMode {
    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "HIGHEST_SPECIFICITY" => Ok(Self::HighestSpecificity),
            "PRIORITY_FIRST" => Ok(Self::PriorityFirst),
            "EXCLUSIVE_AGREEMENT" => Ok(Self::ExclusiveAgreement),
            other => Err(EngineError::Validation {
                code: "INVALID_PRECEDENCE_MODE",
                message: format!("Unknown rule precedence mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InheritanceStopLevel {
    #[default]
    AllowFallback,
    CurrentCompanyOnly,
    CurrentGroupOnly,
    CurrentRegionOnly,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HydratedPriceSetDto {
    pub price_set: PriceSetDto,
    pub prices: Vec<crate::models::PriceDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResolvedPriceComponent {
    pub price_id: Option<PriceId>,
    pub price_list_id: Option<PriceListId>,
    pub list_type: Option<PriceListType>,
    pub amount_minor: i64,
    pub raw_amount_str: String,
    pub is_tax_inclusive: bool,
    pub min_quantity: i64,
    pub max_quantity: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalculatedPriceDto {
    pub price_set_id: PriceSetId,
    pub variant_id: VariantId,
    pub currency_code: CurrencyCode,
    pub quantity: i64,
    pub calculated_unit_minor: i64,
    pub raw_calculated_amount_str: String,
    pub original_unit_minor: Option<i64>,
    pub raw_original_amount_str: Option<String>,
    pub pre_tax_unit_minor: i64,
    pub line_total_minor: i64,
    pub savings_minor: i64,
    pub prior_30d_lowest_minor: Option<i64>,
    pub is_calculated_price_price_list: bool,
    pub is_calculated_price_tax_inclusive: bool,
    pub is_original_price_price_list: bool,
    pub is_original_price_tax_inclusive: bool,
    pub fx_converted: bool,
    pub cost_minor: Option<i64>,
    pub margin_minor: Option<i64>,
    pub seller_id: Option<SellerId>,
    pub calculated_price: Option<ResolvedPriceComponent>,
    pub original_price: Option<ResolvedPriceComponent>,
    pub quote_hmac: Option<String>,
    pub quote_expires_at_ms: Option<i64>,
}
