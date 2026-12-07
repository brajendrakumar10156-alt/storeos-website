//! Domain DTOs, query filters, selectors, link sync inputs, and marketing models for `storeos-sales-channel`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    ApiKeyId, CreatorAffiliateId, EngineError, LocationId, ProductId, SalesChannelId,
    SecretString, ShopId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SalesChannelKind {
    #[default]
    Webshop,
    WhatsApp,
    HeadlessPk,
    PosCounter,
}

impl SalesChannelKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Webshop => "WEBSHOP",
            Self::WhatsApp => "WHATSAPP",
            Self::HeadlessPk => "HEADLESS_PK",
            Self::PosCounter => "POS_COUNTER",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "WEBSHOP" => Ok(Self::Webshop),
            "WHATSAPP" => Ok(Self::WhatsApp),
            "HEADLESS_PK" => Ok(Self::HeadlessPk),
            "POS_COUNTER" => Ok(Self::PosCounter),
            _ => Err(EngineError::Validation {
                code: "INVALID_CHANNEL_KIND",
                message: format!("Unsupported sales channel kind '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DataSharingLevel {
    Standard,
    Enhanced,
    #[default]
    Maximum,
}

impl DataSharingLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "STANDARD",
            Self::Enhanced => "ENHANCED",
            Self::Maximum => "MAXIMUM",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "STANDARD" => Ok(Self::Standard),
            "ENHANCED" => Ok(Self::Enhanced),
            "MAXIMUM" => Ok(Self::Maximum),
            _ => Err(EngineError::Validation {
                code: "INVALID_DATA_SHARING_LEVEL",
                message: format!("Unsupported data sharing level '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SalesChannelDto {
    pub id: SalesChannelId,
    pub shop_id: ShopId,
    pub name: String,
    pub description: Option<String>,
    pub channel_kind: SalesChannelKind,
    pub is_disabled: bool,
    pub metadata: Map<String, Value>,
    #[serde(default)]
    pub location_ids: Vec<LocationId>,
    #[serde(default)]
    pub product_ids: Vec<ProductId>,
    #[serde(default)]
    pub api_key_ids: Vec<ApiKeyId>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateSalesChannelInput {
    pub name: String,
    pub description: Option<String>,
    #[serde(default)]
    pub channel_kind: SalesChannelKind,
    #[serde(default)]
    pub is_disabled: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSalesChannelInput {
    pub expected_version: Option<i64>,
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub channel_kind: Option<SalesChannelKind>,
    pub is_disabled: Option<bool>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpsertSalesChannelInput {
    pub id: Option<SalesChannelId>,
    pub expected_version: Option<i64>,
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub channel_kind: Option<SalesChannelKind>,
    pub is_disabled: Option<bool>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SalesChannelSelector {
    #[serde(default)]
    pub ids: Vec<SalesChannelId>,
    #[serde(default)]
    pub names: Vec<String>,
    pub channel_kind: Option<SalesChannelKind>,
    pub is_disabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SalesChannelFilter {
    pub q: Option<String>,
    #[serde(default)]
    pub ids: Vec<SalesChannelId>,
    #[serde(default)]
    pub names: Vec<String>,
    pub description: Option<String>,
    pub is_disabled: Option<bool>,
    pub channel_kind: Option<SalesChannelKind>,
    #[serde(default)]
    pub location_ids: Vec<LocationId>,
    #[serde(default)]
    pub publishable_key_ids: Vec<ApiKeyId>,
    pub created_after_ms: Option<i64>,
    pub created_before_ms: Option<i64>,
    pub updated_after_ms: Option<i64>,
    pub updated_before_ms: Option<i64>,
    pub with_deleted: bool,
    pub include_links: bool,
    pub order_desc: bool,
    pub take: Option<u32>,
    pub skip: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncChannelLinksInput<Id> {
    #[serde(default)]
    pub add: Vec<Id>,
    #[serde(default)]
    pub remove: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncChannelLinksOutcome {
    pub sales_channel_id: SalesChannelId,
    pub added_count: usize,
    pub removed_count: usize,
}

#[derive(Clone, Debug)]
pub struct ConfigurePixelInput {
    pub sales_channel_id: SalesChannelId,
    pub meta_pixel_id: Option<String>,
    pub meta_capi_token: Option<SecretString>,
    pub tiktok_pixel_id: Option<String>,
    pub tiktok_token: Option<SecretString>,
    pub ga4_measurement_id: Option<String>,
    pub data_sharing_level: DataSharingLevel,
}

/// Public pixel configuration projection (`gateway_secret` redacted via `to_filtered_json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelConfigDto {
    pub sales_channel_id: SalesChannelId,
    pub meta_pixel_id: Option<String>,
    pub has_meta_capi_token: bool,
    pub tiktok_pixel_id: Option<String>,
    pub has_tiktok_token: bool,
    pub ga4_measurement_id: Option<String>,
    pub data_sharing_level: DataSharingLevel,
    pub attribution_window: String,
    pub gateway_secret: Option<String>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsealedPixelSecrets {
    pub meta_capi_token: Option<SecretString>,
    pub tiktok_token: Option<SecretString>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterAffiliateInput {
    pub sales_channel_id: Option<SalesChannelId>,
    pub ref_code: String,
    pub creator_name: String,
    pub commission_bps: u32,
    pub hold_window_days: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatorAffiliateDto {
    pub id: CreatorAffiliateId,
    pub shop_id: ShopId,
    pub sales_channel_id: Option<SalesChannelId>,
    pub ref_code: String,
    pub creator_name: String,
    pub commission_bps: u32,
    pub hold_window_days: u32,
    pub attributed_paise: i64,
    pub query_link_suffix: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpsertSeoConfigInput {
    pub gsc_txt_record: Option<String>,
    pub indexnow_key: Option<String>,
    pub llms_txt_enabled: bool,
    pub sitemap_last_ping_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeoConfigDto {
    pub shop_id: ShopId,
    pub gsc_txt_record: Option<String>,
    pub indexnow_key: Option<String>,
    pub llms_txt_enabled: bool,
    pub sitemap_last_ping_ms: Option<i64>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveFunnelCountersDto {
    pub sales_channel_id: SalesChannelId,
    pub active_carts: i64,
    pub checking_out: i64,
    pub purchased_count: i64,
    pub purchased_paise: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogFeedItem {
    pub id: String,
    pub title: String,
    pub description: String,
    pub handle: String,
    pub image_url: String,
    #[serde(default)]
    pub video_url: Option<String>,
    pub price_paise: i64,
    pub currency: String,
    pub in_stock: bool,
    pub brand: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoSitemapEntry {
    pub page_path: String,
    pub title: String,
    pub description: String,
    pub thumbnail_url: String,
    pub content_url: String,
    #[serde(default)]
    pub duration_secs: Option<u32>,
}
