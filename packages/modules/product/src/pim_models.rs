//! Taxonomy, PIM attributes, swatches, digital downloads, cross-sells, combos,
//! `[+ Add Column]` custom schema, SEO redirects, CSV import preview & purchase bounds DTOs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    ColorSwatchId, CustomSchemaFieldId, Paise, ProductAttributeId, ProductAttributeValueId,
    ProductCategoryId, ProductCollectionId, ProductComboId, ProductComboItemId,
    ProductCrossSellId, ProductDownloadId, ProductId, ProductImportId, ProductTagId,
    ProductTypeId, ShopId, UrlRedirectId, VariantId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CollectionMode {
    Manual,
    Smart,
}

impl CollectionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "MANUAL",
            Self::Smart => "SMART",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MANUAL" => Some(Self::Manual),
            "SMART" => Some(Self::Smart),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MatchMode {
    All,
    Any,
}

impl MatchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Any => "ANY",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ALL" => Some(Self::All),
            "ANY" => Some(Self::Any),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CrossSellKind {
    Related,
    Accessory,
    Upsell,
    Bundle,
}

impl CrossSellKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Related => "RELATED",
            Self::Accessory => "ACCESSORY",
            Self::Upsell => "UPSELL",
            Self::Bundle => "BUNDLE",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RELATED" => Some(Self::Related),
            "ACCESSORY" | "ACCESSORIES" => Some(Self::Accessory),
            "UPSELL" => Some(Self::Upsell),
            "BUNDLE" => Some(Self::Bundle),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CustomFieldType {
    Text,
    Integer,
    Boolean,
    Url,
}

impl CustomFieldType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::Integer => "INTEGER",
            Self::Boolean => "BOOLEAN",
            Self::Url => "URL",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "TEXT" => Some(Self::Text),
            "INTEGER" => Some(Self::Integer),
            "BOOLEAN" => Some(Self::Boolean),
            "URL" => Some(Self::Url),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SmartRule {
    TagEquals(String),
    TypeEquals(String),
    VendorEquals(String),
    PriceLtPaise(i64),
    PriceGtPaise(i64),
    InventoryStockGt(i64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductTypeDto {
    pub id: ProductTypeId,
    pub shop_id: ShopId,
    pub value: String,
    pub is_shipping_required: bool,
    pub is_digital: bool,
    pub has_variants: bool,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductTagDto {
    pub id: ProductTagId,
    pub shop_id: ShopId,
    pub value: String,
    pub slug: String,
    pub color_hex: Option<String>,
    pub visible_to_customers: bool,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductCategoryDto {
    pub id: ProductCategoryId,
    pub shop_id: ShopId,
    pub name: String,
    pub handle: String,
    pub description: Option<String>,
    pub mpath: String,
    pub parent_category_id: Option<ProductCategoryId>,
    pub main_image: Option<String>,
    pub is_active: bool,
    pub is_internal: bool,
    pub rank: i64,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductCollectionDto {
    pub id: ProductCollectionId,
    pub shop_id: ShopId,
    pub title: String,
    pub handle: String,
    pub collection_mode: CollectionMode,
    pub match_mode: MatchMode,
    pub rules: Vec<SmartRule>,
    pub sort_order: String,
    pub thumbnail: Option<String>,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductAttributeDto {
    pub id: ProductAttributeId,
    pub shop_id: ShopId,
    pub handle: String,
    pub name: String,
    pub ui_component: String,
    pub is_filterable: bool,
    pub is_required: bool,
    pub is_internal: bool,
    pub values: Vec<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductAttributeValueDto {
    pub id: ProductAttributeValueId,
    pub product_id: ProductId,
    pub attribute_id: ProductAttributeId,
    pub value_text: String,
    pub is_filterable_visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductDownloadDto {
    pub id: ProductDownloadId,
    pub shop_id: ShopId,
    pub product_id: ProductId,
    pub variant_id: Option<VariantId>,
    pub label: String,
    pub b2_object_key: Option<String>,
    pub max_downloads: i64,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductCrossSellDto {
    pub id: ProductCrossSellId,
    pub product_id: ProductId,
    pub target_product_id: ProductId,
    pub relation_kind: CrossSellKind,
    pub sort_order: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductComboItemDto {
    pub id: ProductComboItemId,
    pub combo_id: ProductComboId,
    pub product_id: ProductId,
    pub extra_price_minor: Paise,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductComboDto {
    pub id: ProductComboId,
    pub shop_id: ShopId,
    pub name: String,
    pub sequence: i64,
    pub min_choices: i64,
    pub max_choices: i64,
    pub items: Vec<ProductComboItemDto>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorSwatchDto {
    pub id: ColorSwatchId,
    pub shop_id: ShopId,
    pub name: String,
    pub normalized_key: String,
    pub hex_color: Option<String>,
    pub ink_hex: Option<String>,
    pub texture_url: Option<String>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSchemaFieldDto {
    pub id: CustomSchemaFieldId,
    pub shop_id: ShopId,
    pub entity_scope: String,
    pub column_key: String,
    pub field_type: CustomFieldType,
    pub label: String,
    pub is_filterable: bool,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlRedirectDto {
    pub id: UrlRedirectId,
    pub shop_id: ShopId,
    pub from_path: String,
    pub to_path: String,
    pub status_code: u16,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductImportPreviewDto {
    pub id: ProductImportId,
    pub shop_id: ShopId,
    pub status: String,
    pub total_rows: i64,
    pub valid_rows: i64,
    pub error_count: i64,
    pub preview_rows: Vec<Value>,
    pub errors: Vec<String>,
    pub created_by: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseBoundsDto {
    pub variant_id: VariantId,
    pub min_purchase: i64,
    pub max_purchase: i64,
    pub purchase_steps: i64,
    pub valid_step_sample: Vec<i64>,
}
