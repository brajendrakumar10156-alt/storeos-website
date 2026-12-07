//! `storeos-inventory` (`packages/modules/inventory`):
//! SKUs, Multi-Location Stock Levels, Deadlock-Free Lock-Protected Checkout Holds,
//! Immutable Stock Movements Ledger, FEFO Expiry Lots, and Dropship Supplier Safety.

#![forbid(unsafe_code)]

pub mod decoders;
pub mod exports;
pub mod inputs;
pub mod item_mutations;
pub mod items_service;
pub mod level_adjustments;
pub mod levels_service;
pub mod lots_and_dropship;
pub mod migrations;
pub mod models;
pub mod queries;
pub mod repository;
pub mod reservation_lifecycle;
pub mod reservations_service;
pub mod service;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_concurrency;
#[cfg(test)]
mod tests_fefo_rbac;
#[cfg(test)]
mod tests_lifecycle;

pub use inputs::{
    AdjustInventoryInput, BatchInventoryLevelsInput, CreateInventoryItemInput,
    CreateInventoryLevelInput, CreateReservationInput, DeductFefoInput, InventoryItemFilter,
    RegisterDropshipSupplierInput, RegisterLotInput, ReservationFilter, StockMovementFilter,
    TransferStockInput, UpdateInventoryItemInput, UpdateInventoryLevelInput,
    UpdateReservationInput, UpsertInventoryItemInput,
};
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    DropshipMarginVerdict, DropshipSupplierDto, FefoAllocationRecord, FefoDeductResult,
    InventoryItemDto, InventoryLevelDto, InventoryLotDto, ReservationItemDto, ReservationStatus,
    StockMovementDto, StockMovementKind, SupplierMode, UnitScale,
};
pub use service::InventoryService;
