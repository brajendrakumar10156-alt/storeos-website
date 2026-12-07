//! Domain DTOs, filters, FX conversion inputs, and multi-currency settlement models for `storeos-currency`.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise, ShopId};

/// StoreOS market priority tier ordering India -> Bangladesh -> South Asia/GCC -> International.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MarketPriorityTier {
    IndiaPrimary,
    BangladeshPriority,
    SouthAsiaAndGcc,
    GlobalMajor,
    International,
}

impl MarketPriorityTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IndiaPrimary => "INDIA_PRIMARY",
            Self::BangladeshPriority => "BANGLADESH_PRIORITY",
            Self::SouthAsiaAndGcc => "SOUTH_ASIA_AND_GCC",
            Self::GlobalMajor => "GLOBAL_MAJOR",
            Self::International => "INTERNATIONAL",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INDIA_PRIMARY" => Ok(Self::IndiaPrimary),
            "BANGLADESH_PRIORITY" => Ok(Self::BangladeshPriority),
            "SOUTH_ASIA_AND_GCC" => Ok(Self::SouthAsiaAndGcc),
            "GLOBAL_MAJOR" => Ok(Self::GlobalMajor),
            "INTERNATIONAL" => Ok(Self::International),
            other => Err(EngineError::Validation {
                code: "INVALID_MARKET_TIER",
                message: format!("Unknown market priority tier '{other}'"),
            }),
        }
    }
}

/// Complete tenant-aware currency representation compatible with admin/storefront contracts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurrencyDto {
    pub shop_id: ShopId,
    pub code: CurrencyCode,
    pub numeric_code: Option<String>,
    pub symbol: String,
    pub symbol_native: String,
    pub name: String,
    pub name_plural: String,
    pub decimal_digits: u8,
    pub rounding_minor_units: u32,
    pub rounding: String,
    pub tax_inclusive_pricing: bool,
    pub is_enabled: bool,
    pub is_default: bool,
    pub is_legacy: bool,
    pub market_tier: MarketPriorityTier,
    pub priority_rank: u16,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertShopCurrencyInput {
    pub code: String,
    pub symbol: Option<String>,
    pub symbol_native: Option<String>,
    pub name: Option<String>,
    pub name_plural: Option<String>,
    pub rounding_minor_units: Option<u32>,
    pub tax_inclusive_pricing: Option<bool>,
    pub is_enabled: Option<bool>,
    pub is_default: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrencyFilter {
    pub q: Option<String>,
    #[serde(default)]
    pub code: Vec<String>,
    pub market_tier: Option<MarketPriorityTier>,
    pub enabled_only: Option<bool>,
    pub include_legacy: Option<bool>,
    #[serde(default = "default_true")]
    pub priority_sort: bool,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}

impl Default for CurrencyFilter {
    fn default() -> Self {
        Self {
            q: None,
            code: Vec::new(),
            market_tier: None,
            enabled_only: None,
            include_legacy: None,
            priority_sort: true,
            take: None,
            skip: 0,
        }
    }
}

const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyRateFactorDto {
    pub currency: CurrencyCode,
    pub to_factor: Decimal,
    pub from_factor: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxQuoteRecordDto {
    pub shop_id: ShopId,
    pub base_currency: CurrencyCode,
    pub target_currency: CurrencyCode,
    pub to_factor: Decimal,
    pub from_factor: Decimal,
    pub source: String,
    pub expires_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertFxRateInput {
    pub base_currency: String,
    pub target_currency: String,
    pub to_factor: Decimal,
    pub from_factor: Option<Decimal>,
    pub source: Option<String>,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxConversionOutcome {
    pub from_currency: CurrencyCode,
    pub to_currency: CurrencyCode,
    pub base_currency: CurrencyCode,
    pub input_minor: i64,
    pub converted_minor: i64,
    pub rounded_minor: i64,
    pub formatted_input: String,
    pub formatted_output: String,
    pub to_decimal_digits: u8,
}

/// Multi-currency processing amount used for payment authorization/capture/refund settlement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSettlementAmount {
    pub amount_minor: Paise,
    pub currency: CurrencyCode,
}

/// Multi-currency processing state attached to a merchant-authorized payment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAuthorizedSettlement {
    pub amount_minor: Paise,
    pub currency: CurrencyCode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum McpCaptureStatus {
    Charged,
    Started,
    Pending,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCaptureHistoryItem {
    pub status: McpCaptureStatus,
    pub settlement: Option<McpSettlementAmount>,
}
