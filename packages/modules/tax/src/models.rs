//! Core multi-jurisdiction TaxProvider, TaxRegion, TaxRate, TaxRateRule,
//! TaxLine ledger, rounding & shipping tax strategy DTOs (`storeos-tax`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    EngineError, ShopId, TaxLineId, TaxProviderConfigId, TaxRateId, TaxRateRuleId, TaxRegionId,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxProviderCapabilities {
    pub supports_local_tax: bool,
    pub supports_reverse_charge: bool,
    pub supports_proportional_shipping: bool,
    pub supports_einvoice: bool,
    pub supports_external_sync: bool,
}

impl Default for TaxProviderCapabilities {
    fn default() -> Self {
        Self {
            supports_local_tax: true,
            supports_reverse_charge: true,
            supports_proportional_shipping: true,
            supports_einvoice: true,
            supports_external_sync: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxProviderDto {
    pub id: TaxProviderConfigId,
    pub shop_id: ShopId,
    pub provider_id: String,
    pub name: String,
    pub is_enabled: bool,
    pub is_system: bool,
    pub capabilities: TaxProviderCapabilities,
    pub config_masked: Map<String, Value>,
    pub has_credentials: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxRegionDto {
    pub id: TaxRegionId,
    pub shop_id: ShopId,
    pub country_code: String,
    pub province_code: Option<String>,
    pub postal_pattern: Option<String>,
    pub postal_range_start: Option<i64>,
    pub postal_range_end: Option<i64>,
    pub parent_id: Option<TaxRegionId>,
    pub provider_id: Option<String>,
    pub default_combinable: bool,
    pub default_tax_rate_ppm: i64,
    pub metadata: Map<String, Value>,
    pub created_by: Option<String>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxScope {
    #[default]
    All,
    Goods,
    Service,
    Shipping,
    Commission,
}

impl TaxScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Goods => "GOODS",
            Self::Service => "SERVICE",
            Self::Shipping => "SHIPPING",
            Self::Commission => "COMMISSION",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ALL" => Ok(Self::All),
            "GOODS" => Ok(Self::Goods),
            "SERVICE" => Ok(Self::Service),
            "SHIPPING" => Ok(Self::Shipping),
            "COMMISSION" => Ok(Self::Commission),
            other => Err(EngineError::Validation {
                code: "INVALID_TAX_SCOPE",
                message: format!("Unknown tax_scope '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxRateDto {
    pub id: TaxRateId,
    pub shop_id: ShopId,
    pub tax_region_id: TaxRegionId,
    pub name: String,
    pub code: String,
    pub rate_ppm: i64,
    pub cess_ppm: i64,
    pub fixed_per_qty_minor: i64,
    pub tax_scope: TaxScope,
    pub is_default: bool,
    pub is_combinable: bool,
    pub is_compound: bool,
    pub price_include_override: Option<bool>,
    pub customer_group_id: Option<String>,
    pub effective_from_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub metadata: Map<String, Value>,
    pub created_by: Option<String>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxRateRuleReference {
    Product,
    ProductType,
    ProductCategory,
    ProductCollection,
    ProductTag,
    ShippingOption,
    CustomerGroup,
    HsnPrefix,
}

impl TaxRateRuleReference {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Product => "product",
            Self::ProductType => "product_type",
            Self::ProductCategory => "product_category",
            Self::ProductCollection => "product_collection",
            Self::ProductTag => "product_tag",
            Self::ShippingOption => "shipping_option",
            Self::CustomerGroup => "customer_group",
            Self::HsnPrefix => "hsn_prefix",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "product" => Ok(Self::Product),
            "product_type" => Ok(Self::ProductType),
            "product_category" => Ok(Self::ProductCategory),
            "product_collection" => Ok(Self::ProductCollection),
            "product_tag" => Ok(Self::ProductTag),
            "shipping_option" => Ok(Self::ShippingOption),
            "customer_group" => Ok(Self::CustomerGroup),
            "hsn_prefix" => Ok(Self::HsnPrefix),
            other => Err(EngineError::Validation {
                code: "INVALID_TAX_RATE_RULE_REFERENCE",
                message: format!("Unknown tax_rate_rule reference '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxRateRuleDto {
    pub id: TaxRateRuleId,
    pub shop_id: ShopId,
    pub tax_rate_id: TaxRateId,
    pub reference: TaxRateRuleReference,
    pub reference_id: String,
    pub metadata: Map<String, Value>,
    pub created_by: Option<String>,
    pub created_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxLineTargetKind {
    LineItem,
    ShippingMethod,
    Fee,
    Surcharge,
}

impl TaxLineTargetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LineItem => "LINE_ITEM",
            Self::ShippingMethod => "SHIPPING_METHOD",
            Self::Fee => "FEE",
            Self::Surcharge => "SURCHARGE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "LINE_ITEM" => Ok(Self::LineItem),
            "SHIPPING_METHOD" => Ok(Self::ShippingMethod),
            "FEE" => Ok(Self::Fee),
            "SURCHARGE" => Ok(Self::Surcharge),
            other => Err(EngineError::Validation {
                code: "INVALID_TAX_TARGET_KIND",
                message: format!("Unknown tax target kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxabilityReason {
    #[default]
    StandardRated,
    ReducedRated,
    ZeroRated,
    ReverseCharge,
    IntraCommunitySupply,
    Export,
    CustomerExempt,
    ProductExempt,
    NotCollecting,
    NotSubjectToTax,
}

impl TaxabilityReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StandardRated => "STANDARD_RATED",
            Self::ReducedRated => "REDUCED_RATED",
            Self::ZeroRated => "ZERO_RATED",
            Self::ReverseCharge => "REVERSE_CHARGE",
            Self::IntraCommunitySupply => "INTRA_COMMUNITY_SUPPLY",
            Self::Export => "EXPORT",
            Self::CustomerExempt => "CUSTOMER_EXEMPT",
            Self::ProductExempt => "PRODUCT_EXEMPT",
            Self::NotCollecting => "NOT_COLLECTING",
            Self::NotSubjectToTax => "NOT_SUBJECT_TO_TAX",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "STANDARD_RATED" => Ok(Self::StandardRated),
            "REDUCED_RATED" => Ok(Self::ReducedRated),
            "ZERO_RATED" => Ok(Self::ZeroRated),
            "REVERSE_CHARGE" => Ok(Self::ReverseCharge),
            "INTRA_COMMUNITY_SUPPLY" => Ok(Self::IntraCommunitySupply),
            "EXPORT" => Ok(Self::Export),
            "CUSTOMER_EXEMPT" => Ok(Self::CustomerExempt),
            "PRODUCT_EXEMPT" => Ok(Self::ProductExempt),
            "NOT_COLLECTING" => Ok(Self::NotCollecting),
            "NOT_SUBJECT_TO_TAX" => Ok(Self::NotSubjectToTax),
            other => Err(EngineError::Validation {
                code: "INVALID_TAXABILITY_REASON",
                message: format!("Unknown taxability reason '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxLineDto {
    pub id: TaxLineId,
    pub shop_id: ShopId,
    pub target_kind: TaxLineTargetKind,
    pub target_id: String,
    pub order_or_cart_id: String,
    pub provider_id: String,
    pub tax_rate_id: Option<TaxRateId>,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: i64,
    pub is_inclusive: bool,
    pub is_manual: bool,
    pub is_frozen: bool,
    pub taxability_reason: TaxabilityReason,
    pub country_code: String,
    pub state_code: Option<String>,
    pub original_tax_line_id: Option<TaxLineId>,
    pub data: Value,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RoundingMode {
    #[default]
    PerLine,
    GlobalSlab,
}

impl RoundingMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PerLine => "PER_LINE",
            Self::GlobalSlab => "GLOBAL_SLAB",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PER_LINE" => Ok(Self::PerLine),
            "GLOBAL_SLAB" => Ok(Self::GlobalSlab),
            other => Err(EngineError::Validation {
                code: "INVALID_ROUNDING_MODE",
                message: format!("Unknown rounding mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ShippingTaxStrategy {
    FixedRateBps,
    #[default]
    HighestItemRate,
    WeightedBlended,
    ProportionalSplit,
}

impl ShippingTaxStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FixedRateBps => "FIXED_RATE_BPS",
            Self::HighestItemRate => "HIGHEST_ITEM_RATE",
            Self::WeightedBlended => "WEIGHTED_BLENDED",
            Self::ProportionalSplit => "PROPORTIONAL_SPLIT",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "FIXED_RATE_BPS" => Ok(Self::FixedRateBps),
            "HIGHEST_ITEM_RATE" => Ok(Self::HighestItemRate),
            "WEIGHTED_BLENDED" => Ok(Self::WeightedBlended),
            "PROPORTIONAL_SPLIT" => Ok(Self::ProportionalSplit),
            other => Err(EngineError::Validation {
                code: "INVALID_SHIPPING_TAX_STRATEGY",
                message: format!("Unknown shipping tax strategy '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplacementPolicy {
    #[default]
    Replace,
    Upsert,
    None,
}
