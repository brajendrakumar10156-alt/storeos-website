//! Core Product, Variant, Option, Image, and Inventory Link DTOs for `storeos-product`.

pub use crate::pim_models::{
    CollectionMode, ColorSwatchDto, CrossSellKind, CustomFieldType, CustomSchemaFieldDto,
    MatchMode, ProductAttributeDto, ProductAttributeValueDto, ProductCategoryDto,
    ProductCollectionDto, ProductComboDto, ProductComboItemDto, ProductCrossSellDto,
    ProductDownloadDto, ProductImportPreviewDto, ProductTagDto, ProductTypeDto, PurchaseBoundsDto,
    SmartRule, UrlRedirectDto,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    ColorSwatchId, InventoryItemId, Paise, ProductCategoryId, ProductCollectionId, ProductId,
    ProductImageId, ProductOptionId, ProductOptionValueId, ProductTagId, ProductTypeId, SellerId,
    ShopId, UlidId, VariantId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProductStatus {
    Draft,
    Proposed,
    Active,
    Rejected,
    Archived,
}

impl ProductStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Proposed => "PROPOSED",
            Self::Active => "ACTIVE",
            Self::Rejected => "REJECTED",
            Self::Archived => "ARCHIVED",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "DRAFT" => Some(Self::Draft),
            "PROPOSED" => Some(Self::Proposed),
            "ACTIVE" | "PUBLISHED" => Some(Self::Active),
            "REJECTED" => Some(Self::Rejected),
            "ARCHIVED" => Some(Self::Archived),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProductKind {
    Goods,
    Service,
    Combo,
}

impl ProductKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Goods => "GOODS",
            Self::Service => "SERVICE",
            Self::Combo => "COMBO",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "GOODS" | "PHYSICAL" | "CONSU" => Some(Self::Goods),
            "SERVICE" => Some(Self::Service),
            "COMBO" => Some(Self::Combo),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FulfillmentMode {
    Physical,
    DigitalDownload,
    PrintOnDemand,
}

impl FulfillmentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Physical => "PHYSICAL",
            Self::DigitalDownload => "DIGITAL_DOWNLOAD",
            Self::PrintOnDemand => "PRINT_ON_DEMAND",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PHYSICAL" => Some(Self::Physical),
            "DIGITAL_DOWNLOAD" | "DIGITAL" => Some(Self::DigitalDownload),
            "PRINT_ON_DEMAND" | "POD" => Some(Self::PrintOnDemand),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VariantCreationMode {
    Always,
    Dynamic,
    NoVariant,
}

impl VariantCreationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "ALWAYS",
            Self::Dynamic => "DYNAMIC",
            Self::NoVariant => "NO_VARIANT",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ALWAYS" | "INSTANTLY" => Some(Self::Always),
            "DYNAMIC" => Some(Self::Dynamic),
            "NO_VARIANT" | "NEVER" => Some(Self::NoVariant),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OptionDisplayType {
    Pills,
    Select,
    Color,
    Radio,
    Image,
}

impl OptionDisplayType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pills => "PILLS",
            Self::Select => "SELECT",
            Self::Color => "COLOR",
            Self::Radio => "RADIO",
            Self::Image => "IMAGE",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PILLS" => Some(Self::Pills),
            "SELECT" => Some(Self::Select),
            "COLOR" => Some(Self::Color),
            "RADIO" => Some(Self::Radio),
            "IMAGE" => Some(Self::Image),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductOptionValueDto {
    pub id: ProductOptionValueId,
    pub shop_id: ShopId,
    pub option_id: ProductOptionId,
    pub value: String,
    pub swatch_id: Option<ColorSwatchId>,
    pub color_hex: Option<String>,
    pub ink_hex: Option<String>,
    pub texture_url: Option<String>,
    pub price_extra_minor: Paise,
    pub is_custom: bool,
    pub position: i64,
    pub metadata: Map<String, Value>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductOptionDto {
    pub id: ProductOptionId,
    pub shop_id: ShopId,
    pub product_id: ProductId,
    pub title: String,
    pub display_type: OptionDisplayType,
    pub create_variants_mode: VariantCreationMode,
    pub is_exclusive: bool,
    pub position: i64,
    pub metadata: Map<String, Value>,
    pub values: Vec<ProductOptionValueDto>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductImageDto {
    pub id: ProductImageId,
    pub shop_id: ShopId,
    pub product_id: ProductId,
    pub url: String,
    pub alt_text: Option<String>,
    pub rank: i64,
    pub is_cover: bool,
    pub metadata: Map<String, Value>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantInventoryLinkDto {
    pub id: UlidId,
    pub variant_id: VariantId,
    pub inventory_item_id: InventoryItemId,
    pub required_quantity: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductVariantDto {
    pub id: VariantId,
    pub shop_id: ShopId,
    pub product_id: ProductId,
    pub seller_id: Option<SellerId>,
    pub title: String,
    pub sku: Option<String>,
    pub barcode: Option<String>,
    pub ean: Option<String>,
    pub upc: Option<String>,
    pub allow_backorder: bool,
    pub manage_inventory: bool,
    pub requires_lot_tracking: bool,
    pub variant_rank: i64,
    pub mrp_minor: Option<Paise>,
    pub min_purchase: i64,
    pub max_purchase: Option<i64>,
    pub purchase_steps: i64,
    pub purchase_unit: Option<String>,
    pub reference_unit: Option<String>,
    pub weight_grams: Option<i64>,
    pub length_mm: Option<i64>,
    pub height_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub hs_code: Option<String>,
    pub origin_country: Option<String>,
    pub thumbnail: Option<String>,
    pub metadata: Map<String, Value>,
    pub option_value_ids: Vec<ProductOptionValueId>,
    pub inventory_links: Vec<VariantInventoryLinkDto>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductDto {
    pub id: ProductId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub title: String,
    pub subtitle: Option<String>,
    pub handle: String,
    pub description_html: Option<String>,
    pub description_teaser: Option<String>,
    pub is_giftcard: bool,
    pub discountable: bool,
    pub product_kind: ProductKind,
    pub fulfillment_mode: FulfillmentMode,
    pub status: ProductStatus,
    pub moderation_reason: Option<String>,
    pub thumbnail: Option<String>,
    pub type_id: Option<ProductTypeId>,
    pub main_category_id: Option<ProductCategoryId>,
    pub canonical_product_id: Option<ProductId>,
    pub mrp_minor: Option<Paise>,
    pub weight_grams: Option<i64>,
    pub length_mm: Option<i64>,
    pub height_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub hs_code: Option<String>,
    pub origin_country: Option<String>,
    pub manufacturer_info: Option<String>,
    pub packer_info: Option<String>,
    pub importer_info: Option<String>,
    pub net_quantity_label: Option<String>,
    pub shelf_life_days: Option<i64>,
    pub guarantee_months: Option<i64>,
    pub is_closeout: bool,
    pub mark_as_topseller: bool,
    pub restock_time_days: Option<i64>,
    pub release_at_ms: Option<i64>,
    pub discontinue_at_ms: Option<i64>,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub custom_fields: Map<String, Value>,
    pub metadata: Map<String, Value>,
    pub variants: Vec<ProductVariantDto>,
    pub options: Vec<ProductOptionDto>,
    pub images: Vec<ProductImageDto>,
    pub category_ids: Vec<ProductCategoryId>,
    pub collection_ids: Vec<ProductCollectionId>,
    pub tag_ids: Vec<ProductTagId>,
    pub attribute_values: Vec<ProductAttributeValueDto>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}
