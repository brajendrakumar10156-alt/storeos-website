//! `Store`, `StoreCurrency`, `StoreLocale`, `StoreMode`, `StoreOperationalStatus` + validators.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CurrencyCode, EngineError, LocationId, PageSize, RegionId, SalesChannelId, ShopId,
    StoreCompanyId, StoreCurrencyId, StoreLocaleId, SubscriptionState,
};

pub use crate::store_validators::{
    normalize_and_validate_currencies, normalize_and_validate_locale_configs,
    validate_bcp47_locales, validate_iana_timezone, validate_store_domain,
};
pub(crate) use crate::store_validators::canonicalize_bcp47;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StoreMode {
    #[default]
    OnlinePg,
    WhatsappOnly,
    DropshipLocalCod,
    PrintOnDemand,
    Marketplace,
}

impl StoreMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnlinePg => "ONLINE_PG",
            Self::WhatsappOnly => "WHATSAPP_ONLY",
            Self::DropshipLocalCod => "DROPSHIP_LOCAL_COD",
            Self::PrintOnDemand => "PRINT_ON_DEMAND",
            Self::Marketplace => "MARKETPLACE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ONLINE_PG" => Ok(Self::OnlinePg),
            "WHATSAPP_ONLY" => Ok(Self::WhatsappOnly),
            "DROPSHIP_LOCAL_COD" => Ok(Self::DropshipLocalCod),
            "PRINT_ON_DEMAND" => Ok(Self::PrintOnDemand),
            "MARKETPLACE" => Ok(Self::Marketplace),
            _ => Err(EngineError::Validation {
                code: "INVALID_STORE_MODE",
                message: format!("Unknown store_mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StoreOperationalStatus {
    #[default]
    Active,
    Paused,
    Suspended,
}

impl StoreOperationalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::Suspended => "SUSPENDED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ACTIVE" => Ok(Self::Active),
            "PAUSED" => Ok(Self::Paused),
            "SUSPENDED" => Ok(Self::Suspended),
            _ => Err(EngineError::Validation {
                code: "INVALID_STORE_STATUS",
                message: format!("Unknown operational_status '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeightUnit {
    #[default]
    Kg,
    G,
    Lb,
    Oz,
}

impl WeightUnit {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kg => "kg",
            Self::G => "g",
            Self::Lb => "lb",
            Self::Oz => "oz",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "kg" => Ok(Self::Kg),
            "g" => Ok(Self::G),
            "lb" => Ok(Self::Lb),
            "oz" => Ok(Self::Oz),
            _ => Err(EngineError::Validation {
                code: "INVALID_WEIGHT_UNIT",
                message: format!("Unsupported weight_unit '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UnitSystem {
    #[default]
    Metric,
    Imperial,
}

impl UnitSystem {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Metric => "METRIC",
            Self::Imperial => "IMPERIAL",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "METRIC" => Ok(Self::Metric),
            "IMPERIAL" => Ok(Self::Imperial),
            _ => Err(EngineError::Validation {
                code: "INVALID_UNIT_SYSTEM",
                message: format!("Unsupported unit_system '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreCurrencyDto {
    pub id: StoreCurrencyId,
    pub currency_code: CurrencyCode,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreLocaleDto {
    pub id: StoreLocaleId,
    pub locale_code: String,
    pub display_name: String,
    pub url_prefix: String,
    pub is_default: bool,
    pub is_published: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreDto {
    pub id: ShopId,
    pub company_id: Option<StoreCompanyId>,
    pub name: String,
    pub slug: String,
    pub primary_domain: Option<String>,
    pub timezone: String,
    pub default_country_code: String,
    pub default_sales_channel_id: Option<SalesChannelId>,
    pub default_region_id: Option<RegionId>,
    pub default_location_id: Option<LocationId>,
    pub subscription: SubscriptionState,
    pub store_mode: StoreMode,
    pub operational_status: StoreOperationalStatus,
    pub weight_unit: WeightUnit,
    pub unit_system: UnitSystem,
    pub closed_from_ms: Option<i64>,
    pub closed_to_ms: Option<i64>,
    pub closure_note: Option<String>,
    pub next_order_seq: i64,
    pub order_id_suffix: String,
    pub metadata: Map<String, Value>,
    pub supported_currencies: Vec<StoreCurrencyDto>,
    pub supported_locales: Vec<StoreLocaleDto>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

impl StoreDto {
    pub fn default_currency_code(&self) -> Option<CurrencyCode> {
        self.supported_currencies
            .iter()
            .find(|c| c.is_default)
            .map(|c| c.currency_code)
    }

    pub fn default_locale_code(&self) -> Option<String> {
        self.supported_locales
            .iter()
            .find(|l| l.is_default && l.is_published)
            .or_else(|| self.supported_locales.iter().find(|l| l.is_published))
            .or_else(|| self.supported_locales.first())
            .map(|l| l.locale_code.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlugAvailabilityReason {
    Invalid,
    Reserved,
    Taken,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlugAvailabilityDto {
    pub slug: String,
    pub available: bool,
    pub reason: Option<SlugAvailabilityReason>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoreCurrencyInput {
    pub currency_code: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoreLocaleInput {
    pub locale_code: String,
    pub display_name: Option<String>,
    pub url_prefix: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    pub is_published: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateStoreInput {
    pub name: String,
    pub slug: String,
    pub primary_domain: Option<String>,
    pub timezone: Option<String>,
    pub default_sales_channel_id: Option<SalesChannelId>,
    pub default_region_id: Option<RegionId>,
    pub default_location_id: Option<LocationId>,
    #[serde(default)]
    pub supported_currencies: Vec<StoreCurrencyInput>,
    #[serde(default)]
    pub supported_locales: Vec<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    pub company_id: Option<StoreCompanyId>,
    pub default_country_code: Option<String>,
    pub store_mode: Option<StoreMode>,
    pub weight_unit: Option<WeightUnit>,
    pub unit_system: Option<UnitSystem>,
    pub order_id_suffix: Option<String>,
    pub supported_locale_configs: Option<Vec<StoreLocaleInput>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStoreInput {
    pub expected_version: i64,
    pub name: Option<String>,
    pub primary_domain: Option<Option<String>>,
    pub timezone: Option<String>,
    pub default_sales_channel_id: Option<Option<SalesChannelId>>,
    pub default_region_id: Option<Option<RegionId>>,
    pub default_location_id: Option<Option<LocationId>>,
    pub supported_currencies: Option<Vec<StoreCurrencyInput>>,
    pub supported_locales: Option<Vec<String>>,
    pub metadata: Option<Map<String, Value>>,
    pub company_id: Option<Option<StoreCompanyId>>,
    pub default_country_code: Option<String>,
    pub store_mode: Option<StoreMode>,
    pub weight_unit: Option<WeightUnit>,
    pub unit_system: Option<UnitSystem>,
    pub order_id_suffix: Option<String>,
    pub supported_locale_configs: Option<Vec<StoreLocaleInput>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ListStoresFilter {
    pub take: Option<u32>,
    pub skip: u64,
    pub with_deleted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateStoreSubscriptionInput {
    pub target_shop_id: ShopId,
    pub expected_version: i64,
    pub subscription: SubscriptionState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateStoreOperationalStatusInput {
    pub expected_version: i64,
    pub operational_status: StoreOperationalStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateStoreClosureInput {
    pub expected_version: i64,
    pub closed_from_ms: Option<i64>,
    pub closed_to_ms: Option<i64>,
    pub closure_note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoreVersionInput {
    pub expected_version: i64,
}

pub(crate) fn subscription_to_str(state: SubscriptionState) -> &'static str {
    match state {
        SubscriptionState::Trial => "TRIAL",
        SubscriptionState::Active => "ACTIVE",
        SubscriptionState::PastDueGrace => "PAST_DUE_GRACE",
        SubscriptionState::Halted => "HALTED",
    }
}

pub(crate) fn parse_subscription(raw: &str) -> Result<SubscriptionState, EngineError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "TRIAL" => Ok(SubscriptionState::Trial),
        "ACTIVE" => Ok(SubscriptionState::Active),
        "PAST_DUE_GRACE" => Ok(SubscriptionState::PastDueGrace),
        "HALTED" => Ok(SubscriptionState::Halted),
        other => Err(EngineError::Permanent(format!(
            "Invalid subscription_state '{other}' in stores row"
        ))),
    }
}

pub(crate) fn normalize_limit(take: Option<u32>) -> Result<PageSize, EngineError> {
    match take {
        Some(v) => PageSize::try_new(v),
        None => Ok(PageSize::DEFAULT),
    }
}
