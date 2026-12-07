//! Domain DTOs, enums, filter selectors, and routing inputs for `storeos-stock-location`.

use crate::pincode::PincodeZone;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    EngineError, LocationId, SalesChannelId, ShopId, StockLocationAddressId, StockLocationZoneId,
    UlidId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationKind {
    #[default]
    Warehouse,
    DarkStore,
    RetailStore,
    DropshipHub,
}

impl LocationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warehouse => "WAREHOUSE",
            Self::DarkStore => "DARK_STORE",
            Self::RetailStore => "RETAIL_STORE",
            Self::DropshipHub => "DROPSHIP_HUB",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "WAREHOUSE" => Ok(Self::Warehouse),
            "DARK_STORE" => Ok(Self::DarkStore),
            "RETAIL_STORE" => Ok(Self::RetailStore),
            "DROPSHIP_HUB" => Ok(Self::DropshipHub),
            _ => Err(EngineError::Validation {
                code: "INVALID_LOCATION_KIND",
                message: format!("Unsupported stock location kind '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickAndCollectMode {
    #[default]
    Disabled,
    LocalStock,
    AllWarehouses,
}

impl ClickAndCollectMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "DISABLED",
            Self::LocalStock => "LOCAL_STOCK",
            Self::AllWarehouses => "ALL_WAREHOUSES",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "DISABLED" => Ok(Self::Disabled),
            "LOCAL_STOCK" => Ok(Self::LocalStock),
            "ALL_WAREHOUSES" => Ok(Self::AllWarehouses),
            _ => Err(EngineError::Validation {
                code: "INVALID_CLICK_AND_COLLECT",
                message: format!("Unsupported click_and_collect mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLocationAddressDto {
    pub id: StockLocationAddressId,
    pub shop_id: ShopId,
    pub address_1: String,
    pub address_2: Option<String>,
    pub company: Option<String>,
    pub city: Option<String>,
    pub country_code: String,
    pub phone: Option<String>,
    pub postal_code: Option<String>,
    pub province: Option<String>,
    pub gst_state_code: Option<String>,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLocationDto {
    pub id: LocationId,
    pub shop_id: ShopId,
    pub name: String,
    pub address_id: Option<StockLocationAddressId>,
    pub address: Option<StockLocationAddressDto>,
    pub location_kind: LocationKind,
    pub click_and_collect: ClickAndCollectMode,
    pub is_private: bool,
    pub is_default: bool,
    pub priority_rank: i32,
    pub dispatch_cutoff_hour_ist: u8,
    pub origin_state_code: Option<String>,
    pub gstin_branch: Option<String>,
    pub fulfillment_set_ids: Vec<UlidId>,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

/// Sanitized public storefront pickup view omitting internal GSTIN, phone, cutoff, and metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicPickupLocationDto {
    pub id: LocationId,
    pub name: String,
    pub click_and_collect: ClickAndCollectMode,
    pub address_1: Option<String>,
    pub address_2: Option<String>,
    pub city: Option<String>,
    pub province: Option<String>,
    pub postal_code: Option<String>,
    pub country_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLocationServiceZoneDto {
    pub id: StockLocationZoneId,
    pub shop_id: ShopId,
    pub stock_location_id: LocationId,
    pub country_code: String,
    pub postal_prefix: String,
    pub state_code: Option<String>,
    pub cod_allowed: bool,
    pub zone_priority: i32,
    pub estimated_min_days: u16,
    pub estimated_max_days: u16,
    pub is_active: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedGodownDto {
    pub location: StockLocationDto,
    pub matched_prefix: String,
    pub cod_allowed: bool,
    pub destination_zone: Option<PincodeZone>,
    pub destination_state_code: Option<String>,
    pub is_intra_state_gst: bool,
    pub estimated_min_days: u16,
    pub estimated_max_days: u16,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StockLocationAddressInput {
    pub id: Option<StockLocationAddressId>,
    pub address_1: String,
    pub address_2: Option<String>,
    pub company: Option<String>,
    pub city: Option<String>,
    pub country_code: String,
    pub phone: Option<String>,
    pub postal_code: Option<String>,
    pub province: Option<String>,
    pub gst_state_code: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateStockLocationInput {
    pub name: String,
    pub address: Option<StockLocationAddressInput>,
    pub location_kind: Option<LocationKind>,
    pub click_and_collect: Option<ClickAndCollectMode>,
    pub is_private: Option<bool>,
    pub is_default: Option<bool>,
    pub priority_rank: Option<i32>,
    pub dispatch_cutoff_hour_ist: Option<u8>,
    pub origin_state_code: Option<String>,
    pub gstin_branch: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStockLocationInput {
    pub name: Option<String>,
    pub address: Option<StockLocationAddressInput>,
    pub location_kind: Option<LocationKind>,
    pub click_and_collect: Option<ClickAndCollectMode>,
    pub is_private: Option<bool>,
    pub is_default: Option<bool>,
    pub priority_rank: Option<i32>,
    pub dispatch_cutoff_hour_ist: Option<u8>,
    pub origin_state_code: Option<Option<String>>,
    pub gstin_branch: Option<Option<String>>,
    pub metadata: Option<Map<String, Value>>,
    pub expected_version: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpsertStockLocationInput {
    pub id: Option<LocationId>,
    pub name: String,
    pub address: Option<StockLocationAddressInput>,
    pub location_kind: Option<LocationKind>,
    pub click_and_collect: Option<ClickAndCollectMode>,
    pub is_private: Option<bool>,
    pub is_default: Option<bool>,
    pub priority_rank: Option<i32>,
    pub dispatch_cutoff_hour_ist: Option<u8>,
    pub origin_state_code: Option<String>,
    pub gstin_branch: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    pub expected_version: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StockLocationFilter {
    pub q: Option<String>,
    #[serde(default)]
    pub ids: Vec<LocationId>,
    #[serde(default)]
    pub names: Vec<String>,
    pub country_code: Option<String>,
    pub location_kind: Option<LocationKind>,
    pub click_and_collect: Option<ClickAndCollectMode>,
    pub is_private: Option<bool>,
    pub is_default: Option<bool>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub with_deleted: bool,
    pub include_address: bool,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceZoneRuleInput {
    pub country_code: String,
    pub postal_prefix: String,
    pub state_code: Option<String>,
    pub cod_allowed: Option<bool>,
    pub zone_priority: Option<i32>,
    pub estimated_min_days: Option<u16>,
    pub estimated_max_days: Option<u16>,
    pub is_active: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolveDestinationInput {
    pub sales_channel_id: Option<SalesChannelId>,
    pub country_code: String,
    pub postal_code: Option<String>,
    #[serde(default)]
    pub cod_blocked_pins: Vec<String>,
}
