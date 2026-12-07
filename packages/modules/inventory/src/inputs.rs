//! Request, mutation, and filter input structs for `storeos-inventory`.

use crate::models::{ReservationStatus, StockMovementKind, SupplierMode, UnitScale};
use serde::Deserialize;
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CartId, DropshipSupplierId, FindParams, InventoryItemId, LocationId, OrderId, Paise,
    ReservationId, VariantId, VendorId,
};

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CreateInventoryItemInput {
    pub seller_id: Option<VendorId>,
    pub variant_id: Option<VariantId>,
    pub sku: String,
    pub barcode: Option<String>,
    #[serde(default)]
    pub unit_scale: UnitScale,
    pub dropship_supplier_id: Option<DropshipSupplierId>,
    pub supplier_cost_minor: Option<Paise>,
    #[serde(default)]
    pub low_stock_threshold: i64,
    pub requires_shipping: Option<bool>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub thumbnail: Option<String>,
    pub origin_country: Option<String>,
    pub hs_code: Option<String>,
    pub mid_code: Option<String>,
    pub material: Option<String>,
    #[serde(default)]
    pub weight_grams: i64,
    #[serde(default)]
    pub length_mm: i64,
    #[serde(default)]
    pub height_mm: i64,
    #[serde(default)]
    pub width_mm: i64,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateInventoryItemInput {
    pub id: InventoryItemId,
    pub expected_version: i64,
    pub seller_id: Option<Option<VendorId>>,
    pub variant_id: Option<Option<VariantId>>,
    pub sku: Option<String>,
    pub barcode: Option<Option<String>>,
    pub unit_scale: Option<UnitScale>,
    pub dropship_supplier_id: Option<Option<DropshipSupplierId>>,
    pub supplier_cost_minor: Option<Paise>,
    pub low_stock_threshold: Option<i64>,
    pub requires_shipping: Option<bool>,
    pub title: Option<Option<String>>,
    pub description: Option<Option<String>>,
    pub thumbnail: Option<Option<String>>,
    pub origin_country: Option<Option<String>>,
    pub hs_code: Option<Option<String>>,
    pub mid_code: Option<Option<String>>,
    pub material: Option<Option<String>>,
    pub weight_grams: Option<i64>,
    pub length_mm: Option<i64>,
    pub height_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpsertInventoryItemInput {
    pub id: Option<InventoryItemId>,
    pub expected_version: Option<i64>,
    pub seller_id: Option<VendorId>,
    pub variant_id: Option<VariantId>,
    pub sku: String,
    pub barcode: Option<String>,
    #[serde(default)]
    pub unit_scale: UnitScale,
    pub supplier_cost_minor: Option<Paise>,
    #[serde(default)]
    pub low_stock_threshold: i64,
    pub requires_shipping: Option<bool>,
    pub title: Option<String>,
    pub origin_country: Option<String>,
    pub hs_code: Option<String>,
    pub weight_grams: i64,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InventoryItemFilter {
    pub q: Option<String>,
    pub ids: Option<Vec<InventoryItemId>>,
    pub skus: Option<Vec<String>>,
    pub seller_id: Option<VendorId>,
    pub variant_id: Option<VariantId>,
    pub origin_country: Option<String>,
    pub hs_code: Option<String>,
    #[serde(default)]
    pub include_levels: bool,
    #[serde(default)]
    pub with_deleted: bool,
    #[serde(default)]
    pub page: FindParams,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateInventoryLevelInput {
    pub inventory_item_id: InventoryItemId,
    pub location_id: LocationId,
    #[serde(default)]
    pub stocked_quantity: i64,
    #[serde(default)]
    pub incoming_quantity: i64,
    #[serde(default)]
    pub unavailable_quantity: i64,
    #[serde(default)]
    pub allow_backorder_default: bool,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpdateInventoryLevelInput {
    pub inventory_item_id: InventoryItemId,
    pub location_id: LocationId,
    pub expected_version: i64,
    pub stocked_quantity: Option<i64>,
    pub incoming_quantity: Option<i64>,
    pub unavailable_quantity: Option<i64>,
    pub allow_backorder_default: Option<bool>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AdjustInventoryInput {
    pub inventory_item_id: InventoryItemId,
    pub location_id: LocationId,
    pub delta: i64,
    pub expected_version: Option<i64>,
    #[serde(default)]
    pub force_allow_negative: bool,
    pub reason: Option<String>,
    pub reference_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct BatchInventoryLevelsInput {
    #[serde(default)]
    pub create: Vec<CreateInventoryLevelInput>,
    #[serde(default)]
    pub update: Vec<UpdateInventoryLevelInput>,
    #[serde(default)]
    pub delete: Vec<(InventoryItemId, LocationId)>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateReservationInput {
    pub inventory_item_id: InventoryItemId,
    pub location_id: LocationId,
    pub order_id: Option<OrderId>,
    pub cart_id: Option<CartId>,
    pub line_item_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub quantity: i64,
    #[serde(default)]
    pub allow_backorder: bool,
    #[serde(default)]
    pub is_allocated: bool,
    pub expected_version: Option<i64>,
    pub ttl_ms: Option<i64>,
    pub description: Option<String>,
    pub external_id: Option<String>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpdateReservationInput {
    pub id: ReservationId,
    pub expected_version: i64,
    pub location_id: Option<LocationId>,
    pub quantity: Option<i64>,
    pub allow_backorder: Option<bool>,
    pub line_item_id: Option<Option<String>>,
    pub description: Option<Option<String>>,
    pub expires_at_ms: Option<i64>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ReservationFilter {
    pub ids: Option<Vec<ReservationId>>,
    pub inventory_item_id: Option<InventoryItemId>,
    pub location_id: Option<LocationId>,
    pub order_id: Option<OrderId>,
    pub cart_id: Option<CartId>,
    pub line_item_id: Option<String>,
    pub status: Option<ReservationStatus>,
    #[serde(default)]
    pub include_expired: bool,
    #[serde(default)]
    pub page: FindParams,
}

#[derive(Clone, Debug, Deserialize)]
pub struct TransferStockInput {
    pub inventory_item_id: InventoryItemId,
    pub from_location_id: LocationId,
    pub to_location_id: LocationId,
    pub quantity: i64,
    pub from_expected_version: i64,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RegisterLotInput {
    pub inventory_item_id: InventoryItemId,
    pub location_id: LocationId,
    pub lot_code: String,
    pub qty_available: i64,
    pub cost_per_unit_minor: Option<Paise>,
    pub manufactured_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DeductFefoInput {
    pub inventory_item_id: InventoryItemId,
    pub location_id: Option<LocationId>,
    pub quantity: i64,
    pub reference_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RegisterDropshipSupplierInput {
    pub name: String,
    pub supplier_mode: SupplierMode,
    pub on_time_rate_bps: u32,
    pub cancellation_rate_bps: u32,
    pub dissatisfaction_rate_bps: u32,
    pub rto_rate_bps: u32,
    #[serde(default)]
    pub auto_confirm_orders: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct StockMovementFilter {
    pub inventory_item_id: Option<InventoryItemId>,
    pub location_id: Option<LocationId>,
    pub movement_kind: Option<StockMovementKind>,
    #[serde(default)]
    pub page: FindParams,
}
