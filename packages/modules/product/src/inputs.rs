//! Input & filter DTOs for `storeos-product`.

use crate::models::{
    CollectionMode, CrossSellKind, CustomFieldType, FulfillmentMode, MatchMode, OptionDisplayType,
    ProductKind, ProductStatus, SmartRule, VariantCreationMode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    ColorSwatchId, FindParams, InventoryItemId, Paise, ProductAttributeId, ProductCategoryId,
    ProductCollectionId, ProductComboId, ProductId, ProductOptionId, ProductOptionValueId,
    ProductTagId, ProductTypeId, SalesChannelId, SellerId, VariantId,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateProductInput {
    pub seller_id: Option<SellerId>,
    pub title: String,
    pub subtitle: Option<String>,
    pub handle: Option<String>,
    pub description_html: Option<String>,
    pub is_giftcard: bool,
    pub discountable: bool,
    pub product_kind: Option<ProductKind>,
    pub fulfillment_mode: Option<FulfillmentMode>,
    pub status: Option<ProductStatus>,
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
    pub category_ids: Vec<ProductCategoryId>,
    pub collection_ids: Vec<ProductCollectionId>,
    pub tag_ids: Vec<ProductTagId>,
    pub custom_fields: Option<Map<String, Value>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateProductInput {
    pub expected_version: Option<i64>,
    pub title: Option<String>,
    pub subtitle: Option<Option<String>>,
    pub handle: Option<String>,
    pub description_html: Option<Option<String>>,
    pub discountable: Option<bool>,
    pub thumbnail: Option<Option<String>>,
    pub type_id: Option<Option<ProductTypeId>>,
    pub main_category_id: Option<Option<ProductCategoryId>>,
    pub mrp_minor: Option<Option<Paise>>,
    pub hs_code: Option<Option<String>>,
    pub origin_country: Option<Option<String>>,
    pub manufacturer_info: Option<Option<String>>,
    pub packer_info: Option<Option<String>>,
    pub importer_info: Option<Option<String>>,
    pub net_quantity_label: Option<Option<String>>,
    pub is_closeout: Option<bool>,
    pub mark_as_topseller: Option<bool>,
    pub restock_time_days: Option<Option<i64>>,
    pub release_at_ms: Option<Option<i64>>,
    pub discontinue_at_ms: Option<Option<i64>>,
    pub seo_title: Option<Option<String>>,
    pub seo_description: Option<Option<String>>,
    pub custom_fields: Option<Map<String, Value>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModerateProductInput {
    pub target_status: ProductStatus,
    pub reason: Option<String>,
    pub expected_version: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProductFilter {
    pub q: Option<String>,
    pub status: Option<ProductStatus>,
    pub seller_id: Option<SellerId>,
    pub type_id: Option<ProductTypeId>,
    pub category_id: Option<ProductCategoryId>,
    pub include_descendant_categories: bool,
    pub collection_id: Option<ProductCollectionId>,
    pub tag_id: Option<ProductTagId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub attribute_filter: Option<(ProductAttributeId, String)>,
    pub product_kind: Option<ProductKind>,
    pub fulfillment_mode: Option<FulfillmentMode>,
    pub is_giftcard: Option<bool>,
    pub topseller_only: bool,
    pub with_deleted: bool,
    pub include_relations: bool,
    pub page: FindParams,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateVariantInput {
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
    pub min_purchase: Option<i64>,
    pub max_purchase: Option<i64>,
    pub purchase_steps: Option<i64>,
    pub purchase_unit: Option<String>,
    pub reference_unit: Option<String>,
    pub weight_grams: Option<i64>,
    pub length_mm: Option<i64>,
    pub height_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub hs_code: Option<String>,
    pub origin_country: Option<String>,
    pub thumbnail: Option<String>,
    pub option_value_ids: Vec<ProductOptionValueId>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateVariantInput {
    pub expected_version: Option<i64>,
    pub title: Option<String>,
    pub sku: Option<Option<String>>,
    pub barcode: Option<Option<String>>,
    pub allow_backorder: Option<bool>,
    pub manage_inventory: Option<bool>,
    pub requires_lot_tracking: Option<bool>,
    pub mrp_minor: Option<Option<Paise>>,
    pub min_purchase: Option<i64>,
    pub max_purchase: Option<Option<i64>>,
    pub purchase_steps: Option<i64>,
    pub thumbnail: Option<Option<String>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VariantFilter {
    pub product_id: Option<ProductId>,
    pub q: Option<String>,
    pub sku: Option<String>,
    pub with_deleted: bool,
    pub page: FindParams,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateCategoryInput {
    pub name: String,
    pub handle: Option<String>,
    pub description: Option<String>,
    pub parent_category_id: Option<ProductCategoryId>,
    pub main_image: Option<String>,
    pub is_active: bool,
    pub is_internal: bool,
    pub rank: i64,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateCategoryInput {
    pub expected_version: Option<i64>,
    pub name: Option<String>,
    pub handle: Option<String>,
    pub parent_category_id: Option<Option<ProductCategoryId>>,
    pub is_active: Option<bool>,
    pub is_internal: Option<bool>,
    pub rank: Option<i64>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CategoryFilter {
    pub parent_category_id: Option<ProductCategoryId>,
    pub q: Option<String>,
    pub include_internal: bool,
    pub active_only: bool,
    pub page: FindParams,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateCollectionInput {
    pub title: String,
    pub handle: Option<String>,
    pub collection_mode: Option<CollectionMode>,
    pub match_mode: Option<MatchMode>,
    pub rules: Vec<SmartRule>,
    pub sort_order: Option<String>,
    pub thumbnail: Option<String>,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateCollectionInput {
    pub expected_version: Option<i64>,
    pub title: Option<String>,
    pub handle: Option<String>,
    pub collection_mode: Option<CollectionMode>,
    pub match_mode: Option<MatchMode>,
    pub rules: Option<Vec<SmartRule>>,
    pub sort_order: Option<String>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateOptionInput {
    pub product_id: ProductId,
    pub title: String,
    pub display_type: Option<OptionDisplayType>,
    pub create_variants_mode: Option<VariantCreationMode>,
    pub is_exclusive: bool,
    pub position: i64,
    pub values: Vec<CreateOptionValueInput>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateOptionValueInput {
    pub value: String,
    pub swatch_id: Option<ColorSwatchId>,
    pub color_hex: Option<String>,
    pub texture_url: Option<String>,
    pub price_extra_minor: Option<Paise>,
    pub is_custom: bool,
    pub position: i64,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddOptionExclusionInput {
    pub product_id: ProductId,
    pub option_value_a_id: ProductOptionValueId,
    pub option_value_b_id: ProductOptionValueId,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateImageInput {
    pub product_id: ProductId,
    pub url: String,
    pub alt_text: Option<String>,
    pub rank: i64,
    pub is_cover: bool,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkVariantInventoryInput {
    pub variant_id: VariantId,
    pub inventory_item_id: InventoryItemId,
    pub required_quantity: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateTagInput {
    pub value: String,
    pub slug: Option<String>,
    pub color_hex: Option<String>,
    pub visible_to_customers: bool,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateProductTypeInput {
    pub value: String,
    pub is_shipping_required: bool,
    pub is_digital: bool,
    pub has_variants: bool,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateAttributeInput {
    pub handle: Option<String>,
    pub name: String,
    pub ui_component: Option<String>,
    pub is_filterable: bool,
    pub is_required: bool,
    pub is_internal: bool,
    pub values: Vec<String>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssignAttributeValueInput {
    pub product_id: ProductId,
    pub attribute_id: ProductAttributeId,
    pub value_text: String,
    pub is_filterable_visible: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateSwatchInput {
    pub name: String,
    pub hex_color: Option<String>,
    pub texture_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterCustomSchemaFieldInput {
    pub entity_scope: String,
    pub column_key: String,
    pub field_type: CustomFieldType,
    pub label: String,
    pub is_filterable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateDownloadInput {
    pub product_id: ProductId,
    pub variant_id: Option<VariantId>,
    pub label: String,
    pub b2_object_key: String,
    pub max_downloads: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateCrossSellInput {
    pub product_id: ProductId,
    pub target_product_id: ProductId,
    pub relation_kind: CrossSellKind,
    pub sort_order: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateComboInput {
    pub name: String,
    pub sequence: i64,
    pub min_choices: i64,
    pub max_choices: i64,
    pub items: Vec<(ProductId, Paise)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddComboItemInput {
    pub combo_id: ProductComboId,
    pub product_id: ProductId,
    pub extra_price_minor: Paise,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SmartCandidateSnapshot {
    pub product_id: ProductId,
    pub tags: Vec<String>,
    pub product_type: Option<String>,
    pub vendor: Option<String>,
    pub min_price_paise: i64,
    pub available_stock: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StageCsvImportInput {
    pub csv_text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenerateMatrixInput {
    pub product_id: ProductId,
    pub sku_prefix: Option<String>,
    pub option_ids: Vec<ProductOptionId>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateUrlRedirectInput {
    pub from_path: String,
    pub to_path: String,
    pub status_code: Option<u16>,
}
