//! Domain DTOs, market priority tiers, filters, and mutations for `storeos-region`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, RegionId, ShopId};

/// Geographic priority ordering: India -> Bangladesh -> Nepal/Pakistan/South Asia/GCC -> Global Majors -> International.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CountryPriorityTier {
    IndiaPrimary,
    BangladeshPriority,
    SouthAsiaAndGcc,
    GlobalMajor,
    International,
}

impl CountryPriorityTier {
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
                code: "INVALID_COUNTRY_TIER",
                message: format!("Unknown country priority tier '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountryDto {
    pub iso_2: String,
    pub iso_3: String,
    pub num_code: String,
    pub name: String,
    pub display_name: String,
    pub region_id: Option<RegionId>,
    pub market_tier: CountryPriorityTier,
    pub priority_rank: u16,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionPaymentProviderLinkDto {
    pub payment_provider_id: String,
    pub is_default: bool,
    pub display_order: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionDto {
    pub id: RegionId,
    pub shop_id: ShopId,
    pub name: String,
    pub currency_code: CurrencyCode,
    pub automatic_taxes: bool,
    pub is_tax_inclusive: bool,
    pub countries: Vec<CountryDto>,
    pub payment_providers: Vec<String>,
    pub payment_provider_links: Vec<RegionPaymentProviderLinkDto>,
    pub fulfillment_providers: Vec<String>,
    pub market_tier: CountryPriorityTier,
    pub priority_rank: u16,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateRegionInput {
    pub name: String,
    pub currency_code: String,
    #[serde(default)]
    pub countries: Vec<String>,
    #[serde(default = "default_true")]
    pub automatic_taxes: bool,
    #[serde(default = "default_true")]
    pub is_tax_inclusive: bool,
    #[serde(default)]
    pub payment_providers: Vec<String>,
    #[serde(default)]
    pub fulfillment_providers: Vec<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateRegionInput {
    pub expected_version: Option<i64>,
    pub name: Option<String>,
    pub currency_code: Option<String>,
    pub automatic_taxes: Option<bool>,
    pub is_tax_inclusive: Option<bool>,
    pub countries: Option<Vec<String>>,
    pub payment_providers: Option<Vec<String>>,
    pub fulfillment_providers: Option<Vec<String>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpsertRegionInput {
    pub id: Option<RegionId>,
    pub expected_version: Option<i64>,
    pub name: Option<String>,
    pub currency_code: Option<String>,
    pub automatic_taxes: Option<bool>,
    pub is_tax_inclusive: Option<bool>,
    pub countries: Option<Vec<String>>,
    pub payment_providers: Option<Vec<String>>,
    pub fulfillment_providers: Option<Vec<String>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegionSelector {
    #[serde(default)]
    pub ids: Vec<RegionId>,
    pub name: Option<String>,
    pub currency_code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RegionFilter {
    pub q: Option<String>,
    #[serde(default)]
    pub ids: Vec<RegionId>,
    pub name: Option<String>,
    pub currency_code: Option<String>,
    pub country_code: Option<String>,
    pub automatic_taxes: Option<bool>,
    pub with_deleted: bool,
    #[serde(default = "default_true")]
    pub priority_sort: bool,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}

impl Default for RegionFilter {
    fn default() -> Self {
        Self {
            q: None,
            ids: Vec::new(),
            name: None,
            currency_code: None,
            country_code: None,
            automatic_taxes: None,
            with_deleted: false,
            priority_sort: true,
            take: None,
            skip: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CountryFilter {
    pub q: Option<String>,
    #[serde(default)]
    pub iso_2: Vec<String>,
    #[serde(default)]
    pub iso_3: Vec<String>,
    #[serde(default)]
    pub num_code: Vec<String>,
    pub region_id: Option<RegionId>,
    pub unassigned_only: Option<bool>,
    pub market_tier: Option<CountryPriorityTier>,
    #[serde(default = "default_true")]
    pub priority_sort: bool,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}

impl Default for CountryFilter {
    fn default() -> Self {
        Self {
            q: None,
            iso_2: Vec::new(),
            iso_3: Vec::new(),
            num_code: Vec::new(),
            region_id: None,
            unassigned_only: None,
            market_tier: None,
            priority_sort: true,
            take: None,
            skip: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncRegionPaymentProvidersInput {
    pub region_id: RegionId,
    pub payment_providers: Vec<String>,
    pub default_provider_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRegionPaymentProvidersOutcome {
    pub region_id: RegionId,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub active_providers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeedPriorityRegionsOutcome {
    pub countries_seeded: usize,
    pub regions: Vec<RegionDto>,
}

const fn default_true() -> bool {
    true
}
