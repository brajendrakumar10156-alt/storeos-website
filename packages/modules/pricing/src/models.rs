//! Core enums and entity DTOs for `storeos-pricing`.

pub use crate::models_quote::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CurrencyCode, CurrencyPricingRuleId, EngineError, PriceHistoryId, PriceId, PriceListId,
    PriceListRuleId, PricePreferenceId, PriceRuleId, PriceSetId, ProductId, SellerId, ShopId,
    VariantId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PriceListType {
    Sale,
    Override,
    B2bAgreement,
    VolumeBundle,
}

impl PriceListType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sale => "SALE",
            Self::Override => "OVERRIDE",
            Self::B2bAgreement => "B2B_AGREEMENT",
            Self::VolumeBundle => "VOLUME_BUNDLE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "SALE" => Ok(Self::Sale),
            "OVERRIDE" => Ok(Self::Override),
            "B2B_AGREEMENT" => Ok(Self::B2bAgreement),
            "VOLUME_BUNDLE" => Ok(Self::VolumeBundle),
            other => Err(EngineError::Validation {
                code: "INVALID_PRICE_LIST_TYPE",
                message: format!("Unknown price list type '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PriceListStatus {
    Draft,
    Active,
}

impl PriceListStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Active => "ACTIVE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "DRAFT" => Ok(Self::Draft),
            "ACTIVE" => Ok(Self::Active),
            other => Err(EngineError::Validation {
                code: "INVALID_PRICE_LIST_STATUS",
                message: format!("Unknown price list status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PriceRuleOperator {
    Eq,
    Gt,
    Gte,
    Lt,
    Lte,
    In,
}

impl PriceRuleOperator {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "EQ",
            Self::Gt => "GT",
            Self::Gte => "GTE",
            Self::Lt => "LT",
            Self::Lte => "LTE",
            Self::In => "IN",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "EQ" => Ok(Self::Eq),
            "GT" => Ok(Self::Gt),
            "GTE" => Ok(Self::Gte),
            "LT" => Ok(Self::Lt),
            "LTE" => Ok(Self::Lte),
            "IN" => Ok(Self::In),
            other => Err(EngineError::Validation {
                code: "INVALID_RULE_OPERATOR",
                message: format!("Unknown price rule operator '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FormulaMode {
    #[default]
    Fixed,
    DiscountBps,
    MarkupBps,
    CostPlus,
}

impl FormulaMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "FIXED",
            Self::DiscountBps => "DISCOUNT_BPS",
            Self::MarkupBps => "MARKUP_BPS",
            Self::CostPlus => "COST_PLUS",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "FIXED" => Ok(Self::Fixed),
            "DISCOUNT_BPS" => Ok(Self::DiscountBps),
            "MARKUP_BPS" => Ok(Self::MarkupBps),
            "COST_PLUS" => Ok(Self::CostPlus),
            other => Err(EngineError::Validation {
                code: "INVALID_FORMULA_MODE",
                message: format!("Unknown pricing formula mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceSetDto {
    pub id: PriceSetId,
    pub shop_id: ShopId,
    pub variant_id: VariantId,
    pub title: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceListRuleDto {
    pub id: PriceListRuleId,
    pub shop_id: ShopId,
    pub price_list_id: PriceListId,
    pub attribute: String,
    pub values: Vec<String>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceListDto {
    pub id: PriceListId,
    pub shop_id: ShopId,
    pub title: String,
    pub description: String,
    pub list_type: PriceListType,
    pub status: PriceListStatus,
    pub precedence_priority: i64,
    pub merge_allowed: bool,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub rules_count: i64,
    pub rules: Vec<PriceListRuleDto>,
    pub product_ids: Vec<ProductId>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceRuleDto {
    pub id: PriceRuleId,
    pub shop_id: ShopId,
    pub price_id: PriceId,
    pub attribute: String,
    pub value: String,
    pub operator: PriceRuleOperator,
    pub priority: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceDto {
    pub id: PriceId,
    pub shop_id: ShopId,
    pub price_set_id: PriceSetId,
    pub price_list_id: Option<PriceListId>,
    pub title: Option<String>,
    pub currency_code: CurrencyCode,
    pub amount_minor: i64,
    pub raw_amount_str: String,
    pub compare_at_minor: Option<i64>,
    pub cost_minor: Option<i64>,
    pub min_margin_minor: Option<i64>,
    pub max_margin_minor: Option<i64>,
    pub max_discount_bps: Option<i64>,
    pub formula_mode: FormulaMode,
    pub formula_bps: i64,
    pub formula_round_multiple: Option<i64>,
    pub formula_surcharge_minor: i64,
    pub min_quantity: i64,
    pub max_quantity: Option<i64>,
    pub seller_id: Option<SellerId>,
    pub rules_count: i64,
    pub rules: Vec<PriceRuleDto>,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PricePreferenceDto {
    pub id: PricePreferenceId,
    pub shop_id: ShopId,
    pub attribute: String,
    pub value: Option<String>,
    pub is_tax_inclusive: bool,
    pub default_tax_bps: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurrencyPricingRuleDto {
    pub id: CurrencyPricingRuleId,
    pub shop_id: ShopId,
    pub currency_code: CurrencyCode,
    pub charm_ending_minor: Option<i64>,
    pub fx_margin_bps: i64,
    pub is_enabled: bool,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceHistoryEntryDto {
    pub id: PriceHistoryId,
    pub shop_id: ShopId,
    pub price_set_id: PriceSetId,
    pub variant_id: VariantId,
    pub currency_code: CurrencyCode,
    pub amount_minor: i64,
    pub compare_at_minor: Option<i64>,
    pub seller_id: Option<SellerId>,
    pub reason: String,
    pub recorded_at_ms: i64,
}
