//! Typed domain DTOs and enums for `storeos-inventory`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CartId, DropshipSupplierId, EngineError, InventoryItemId, InventoryLevelId,
    InventoryLotId, LocationId, OrderId, Paise, ReservationId, StockMovementId, VariantId, VendorId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UnitScale {
    #[default]
    Units,
    MilliKg,
    MilliMeters,
}

impl UnitScale {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Units => "UNITS",
            Self::MilliKg => "MILLI_KG",
            Self::MilliMeters => "MILLI_METERS",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "UNITS" | "" => Ok(Self::Units),
            "MILLI_KG" => Ok(Self::MilliKg),
            "MILLI_METERS" => Ok(Self::MilliMeters),
            other => Err(EngineError::Validation {
                code: "INVALID_UNIT_SCALE",
                message: format!("Unsupported unit scale '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SupplierMode {
    OwnStock,
    LocalVendor,
    DropshipLocal,
    PrintOnDemand,
}

impl SupplierMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OwnStock => "OWN_STOCK",
            Self::LocalVendor => "LOCAL_VENDOR",
            Self::DropshipLocal => "DROPSHIP_LOCAL",
            Self::PrintOnDemand => "PRINT_ON_DEMAND",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "OWN_STOCK" => Ok(Self::OwnStock),
            "LOCAL_VENDOR" => Ok(Self::LocalVendor),
            "DROPSHIP_LOCAL" => Ok(Self::DropshipLocal),
            "PRINT_ON_DEMAND" => Ok(Self::PrintOnDemand),
            other => Err(EngineError::Validation {
                code: "INVALID_SUPPLIER_MODE",
                message: format!("Unsupported supplier mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReservationStatus {
    Active,
    Allocated,
    Fulfilled,
    Released,
    Expired,
}

impl ReservationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Allocated => "ALLOCATED",
            Self::Fulfilled => "FULFILLED",
            Self::Released => "RELEASED",
            Self::Expired => "EXPIRED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ACTIVE" => Ok(Self::Active),
            "ALLOCATED" => Ok(Self::Allocated),
            "FULFILLED" => Ok(Self::Fulfilled),
            "RELEASED" => Ok(Self::Released),
            "EXPIRED" => Ok(Self::Expired),
            other => Err(EngineError::Validation {
                code: "INVALID_RESERVATION_STATUS",
                message: format!("Unsupported reservation status '{other}'"),
            }),
        }
    }

    pub const fn is_holding_stock(self) -> bool {
        matches!(self, Self::Active | Self::Allocated)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StockMovementKind {
    Adjustment,
    Reservation,
    Allocation,
    Release,
    ExpiredReap,
    Sale,
    TransferOut,
    TransferIn,
    FefoDeduct,
    RestockReturn,
}

impl StockMovementKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Adjustment => "ADJUSTMENT",
            Self::Reservation => "RESERVATION",
            Self::Allocation => "ALLOCATION",
            Self::Release => "RELEASE",
            Self::ExpiredReap => "EXPIRED_REAP",
            Self::Sale => "SALE",
            Self::TransferOut => "TRANSFER_OUT",
            Self::TransferIn => "TRANSFER_IN",
            Self::FefoDeduct => "FEFO_DEDUCT",
            Self::RestockReturn => "RESTOCK_RETURN",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ADJUSTMENT" => Ok(Self::Adjustment),
            "RESERVATION" => Ok(Self::Reservation),
            "ALLOCATION" => Ok(Self::Allocation),
            "RELEASE" => Ok(Self::Release),
            "EXPIRED_REAP" => Ok(Self::ExpiredReap),
            "SALE" => Ok(Self::Sale),
            "TRANSFER_OUT" => Ok(Self::TransferOut),
            "TRANSFER_IN" => Ok(Self::TransferIn),
            "FEFO_DEDUCT" => Ok(Self::FefoDeduct),
            "RESTOCK_RETURN" => Ok(Self::RestockReturn),
            other => Err(EngineError::Validation {
                code: "INVALID_MOVEMENT_KIND",
                message: format!("Unsupported movement kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryLevelDto {
    pub id: InventoryLevelId,
    pub inventory_item_id: InventoryItemId,
    pub location_id: LocationId,
    pub stocked_quantity: i64,
    pub reserved_quantity: i64,
    pub incoming_quantity: i64,
    pub unavailable_quantity: i64,
    pub available_quantity: i64,
    pub allow_backorder_default: bool,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryItemDto {
    pub id: InventoryItemId,
    pub seller_id: Option<VendorId>,
    pub variant_id: Option<VariantId>,
    pub sku: String,
    pub barcode: Option<String>,
    pub unit_scale: UnitScale,
    pub dropship_supplier_id: Option<DropshipSupplierId>,
    pub supplier_cost_minor: Option<Paise>,
    pub low_stock_threshold: i64,
    pub requires_shipping: bool,
    pub title: Option<String>,
    pub description: Option<String>,
    pub thumbnail: Option<String>,
    pub origin_country: Option<String>,
    pub hs_code: Option<String>,
    pub mid_code: Option<String>,
    pub material: Option<String>,
    pub weight_grams: i64,
    pub length_mm: i64,
    pub height_mm: i64,
    pub width_mm: i64,
    pub location_levels: Vec<InventoryLevelDto>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationItemDto {
    pub id: ReservationId,
    pub inventory_item_id: InventoryItemId,
    pub inventory_level_id: InventoryLevelId,
    pub location_id: LocationId,
    pub order_id: Option<OrderId>,
    pub cart_id: Option<CartId>,
    pub line_item_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub quantity: i64,
    pub allow_backorder: bool,
    pub status: ReservationStatus,
    pub description: Option<String>,
    pub external_id: Option<String>,
    pub created_by: Option<String>,
    pub metadata: Map<String, Value>,
    pub expires_at_ms: i64,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryLotDto {
    pub id: InventoryLotId,
    pub inventory_level_id: InventoryLevelId,
    pub inventory_item_id: InventoryItemId,
    pub location_id: LocationId,
    pub lot_code: String,
    pub qty_available: i64,
    pub cost_per_unit_minor: Option<Paise>,
    pub manufactured_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub is_quarantined: bool,
    pub version: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockMovementDto {
    pub id: StockMovementId,
    pub inventory_item_id: InventoryItemId,
    pub inventory_level_id: InventoryLevelId,
    pub location_id: LocationId,
    pub lot_id: Option<InventoryLotId>,
    pub reservation_id: Option<ReservationId>,
    pub movement_kind: StockMovementKind,
    pub quantity_delta: i64,
    pub balance_after: i64,
    pub reference_id: Option<String>,
    pub actor_id: Option<String>,
    pub reason: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropshipSupplierDto {
    pub id: DropshipSupplierId,
    pub name: String,
    pub supplier_mode: SupplierMode,
    pub on_time_rate_bps: u32,
    pub cancellation_rate_bps: u32,
    pub dissatisfaction_rate_bps: u32,
    pub rto_rate_bps: u32,
    pub auto_confirm_orders: bool,
    pub is_active: bool,
    pub version: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropshipMarginVerdict {
    pub supplier_cost: Paise,
    pub selling_price: Paise,
    pub gross_margin: Paise,
    pub gross_margin_bps: u32,
    pub estimated_net_margin: Paise,
    pub meets_60pct_target: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FefoAllocationRecord {
    pub lot_id: InventoryLotId,
    pub location_id: LocationId,
    pub lot_code: String,
    pub deducted_qty: i64,
    pub expires_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FefoDeductResult {
    pub inventory_item_id: InventoryItemId,
    pub total_deducted: i64,
    pub allocations: Vec<FefoAllocationRecord>,
}
