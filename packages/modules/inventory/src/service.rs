//! Public service facade for `storeos-inventory`.

use crate::inputs::{
    AdjustInventoryInput, BatchInventoryLevelsInput, CreateInventoryItemInput,
    CreateInventoryLevelInput, CreateReservationInput, DeductFefoInput, InventoryItemFilter,
    RegisterDropshipSupplierInput, RegisterLotInput, ReservationFilter, StockMovementFilter,
    TransferStockInput, UpdateInventoryItemInput, UpdateInventoryLevelInput,
    UpdateReservationInput, UpsertInventoryItemInput,
};
use crate::item_mutations::ItemMutationsService;
use crate::items_service::ItemsService;
use crate::level_adjustments::LevelAdjustmentsService;
use crate::levels_service::LevelsService;
use crate::lots_and_dropship::LotsAndDropshipService;
use crate::models::{
    DropshipMarginVerdict, DropshipSupplierDto, FefoDeductResult, InventoryItemDto,
    InventoryLevelDto, InventoryLotDto, ReservationItemDto, StockMovementDto,
};
use crate::queries::InventoryQueries;
use crate::repository::InventoryRepository;
use crate::reservation_lifecycle::ReservationLifecycleService;
use crate::reservations_service::ReservationsService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    DropshipSupplierId, EngineError, InventoryItemId, InventoryLotId, LocationId, OrderId,
    PaginatedResponse, Paise, RequestContext, ReservationId,
};
use storeos_locking::LockCoordinator;
use storeos_mod_common::guard_read;

pub struct InventoryService;

impl InventoryService {
    pub async fn create_inventory_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateInventoryItemInput>,
        now_ms: i64,
    ) -> Result<Vec<InventoryItemDto>, EngineError> {
        ItemsService::create_items(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn retrieve_inventory_item(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &InventoryItemId,
        include_levels: bool,
    ) -> Result<InventoryItemDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "inventory", "read")?;
        InventoryRepository::find_item_by_id(store, ctx, id, false, include_levels)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn list_and_count_inventory_items(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &InventoryItemFilter,
    ) -> Result<PaginatedResponse<InventoryItemDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "inventory", "read")?;
        let (items, count) = InventoryQueries::list_and_count_items(store, ctx, filter).await?;
        Ok(PaginatedResponse::from_offset(items, count, &filter.page))
    }

    pub async fn update_inventory_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateInventoryItemInput,
        now_ms: i64,
    ) -> Result<InventoryItemDto, EngineError> {
        ItemMutationsService::update_item(store, sink, ctx, req, now_ms).await
    }

    pub async fn upsert_inventory_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertInventoryItemInput>,
        now_ms: i64,
    ) -> Result<Vec<InventoryItemDto>, EngineError> {
        ItemMutationsService::upsert_items(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn soft_delete_inventory_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[InventoryItemId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        ItemsService::soft_delete_items(store, sink, ctx, ids, now_ms).await
    }

    pub async fn restore_inventory_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &InventoryItemId,
        now_ms: i64,
    ) -> Result<InventoryItemDto, EngineError> {
        ItemMutationsService::restore_item(store, sink, ctx, id, now_ms).await
    }

    pub async fn delete_permanent_inventory_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &InventoryItemId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        ItemsService::delete_permanent_item(store, sink, ctx, id, now_ms).await
    }

    pub async fn create_inventory_levels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateInventoryLevelInput>,
        now_ms: i64,
    ) -> Result<Vec<InventoryLevelDto>, EngineError> {
        LevelsService::create_levels(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn update_inventory_level(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateInventoryLevelInput,
        now_ms: i64,
    ) -> Result<InventoryLevelDto, EngineError> {
        LevelsService::update_level(store, sink, ctx, req, now_ms).await
    }

    pub async fn delete_inventory_level(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_id: &LocationId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        LevelsService::delete_level(store, sink, ctx, item_id, location_id, now_ms).await
    }

    pub async fn batch_inventory_levels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: BatchInventoryLevelsInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        LevelsService::batch_levels(store, sink, ctx, req, now_ms).await
    }

    pub async fn adjust_inventory(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AdjustInventoryInput,
        now_ms: i64,
    ) -> Result<InventoryLevelDto, EngineError> {
        LevelAdjustmentsService::adjust_inventory(store, sink, ctx, req, now_ms).await
    }

    pub async fn restock_returned_inventory(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AdjustInventoryInput,
        now_ms: i64,
    ) -> Result<InventoryLevelDto, EngineError> {
        LevelAdjustmentsService::restock_returned_inventory(store, sink, ctx, req, now_ms).await
    }

    pub async fn transfer_stock(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: TransferStockInput,
        now_ms: i64,
    ) -> Result<(InventoryLevelDto, InventoryLevelDto), EngineError> {
        LevelAdjustmentsService::transfer_stock(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_available_quantity(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_ids: &[LocationId],
    ) -> Result<i64, EngineError> {
        LevelsService::retrieve_available_quantity(store, ctx, item_id, location_ids).await
    }

    pub async fn confirm_inventory(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_ids: &[LocationId],
        required_qty: i64,
    ) -> Result<bool, EngineError> {
        LevelsService::confirm_inventory(store, ctx, item_id, location_ids, required_qty).await
    }

    pub async fn create_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateReservationInput>,
        now_ms: i64,
    ) -> Result<Vec<ReservationItemDto>, EngineError> {
        ReservationsService::reserve_stock_batch(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn create_reservations_locked(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        coordinator: &LockCoordinator,
        ctx: &RequestContext,
        inputs: Vec<CreateReservationInput>,
        lock_ttl_secs: u64,
        now_ms: i64,
    ) -> Result<Vec<ReservationItemDto>, EngineError> {
        ReservationsService::reserve_stock_locked(
            store,
            sink,
            coordinator,
            ctx,
            inputs,
            lock_ttl_secs,
            now_ms,
        )
        .await
    }

    pub async fn update_reservation(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateReservationInput,
        now_ms: i64,
    ) -> Result<ReservationItemDto, EngineError> {
        ReservationLifecycleService::update_reservation(store, sink, ctx, req, now_ms).await
    }

    pub async fn attach_order_to_reservation(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        reservation_id: &ReservationId,
        expected_version: i64,
        order_id: &OrderId,
        now_ms: i64,
    ) -> Result<ReservationItemDto, EngineError> {
        ReservationLifecycleService::attach_order_to_reservation(
            store,
            sink,
            ctx,
            reservation_id,
            expected_version,
            order_id,
            now_ms,
        )
        .await
    }

    pub async fn release_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[ReservationId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        ReservationLifecycleService::release_reservations(store, sink, ctx, ids, now_ms).await
    }

    pub async fn fulfill_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[ReservationId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        ReservationLifecycleService::fulfill_reservations(store, sink, ctx, ids, now_ms).await
    }

    pub async fn reap_expired_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        max_rows: usize,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        ReservationLifecycleService::reap_expired_reservations(store, sink, ctx, max_rows, now_ms)
            .await
    }

    pub async fn list_and_count_reservations(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &ReservationFilter,
        now_ms: i64,
    ) -> Result<PaginatedResponse<ReservationItemDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "inventory", "read_reservations")?;
        let (items, count) =
            InventoryQueries::list_and_count_reservations(store, &ctx.shop_id, filter, now_ms)
                .await?;
        Ok(PaginatedResponse::from_offset(items, count, &filter.page))
    }

    pub async fn register_lot(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: RegisterLotInput,
        now_ms: i64,
    ) -> Result<InventoryLotDto, EngineError> {
        LotsAndDropshipService::register_lot(store, sink, ctx, req, now_ms).await
    }

    pub async fn set_lot_quarantine(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        lot_id: &InventoryLotId,
        quarantined: bool,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        LotsAndDropshipService::set_lot_quarantine(store, sink, ctx, lot_id, quarantined, now_ms)
            .await
    }

    pub async fn deduct_fefo(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: DeductFefoInput,
        now_ms: i64,
    ) -> Result<FefoDeductResult, EngineError> {
        LotsAndDropshipService::deduct_fefo(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_stock_movements(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &StockMovementFilter,
    ) -> Result<Vec<StockMovementDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "inventory", "read_movements")?;
        InventoryQueries::list_stock_movements(store, &ctx.shop_id, filter).await
    }

    pub async fn register_dropship_supplier(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: RegisterDropshipSupplierInput,
        now_ms: i64,
    ) -> Result<DropshipSupplierId, EngineError> {
        LotsAndDropshipService::register_dropship_supplier(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_dropship_suppliers(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<DropshipSupplierDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "inventory", "read_suppliers")?;
        InventoryQueries::list_dropship_suppliers(store, &ctx.shop_id).await
    }

    pub fn evaluate_dropship_margin(
        supplier_cost: Paise,
        selling_price: Paise,
        estimated_ad_cpa: Paise,
        estimated_rto_shipping: Paise,
    ) -> Result<DropshipMarginVerdict, EngineError> {
        LotsAndDropshipService::evaluate_dropship_margin(
            supplier_cost,
            selling_price,
            estimated_ad_cpa,
            estimated_rto_shipping,
        )
    }

    pub fn export_items_csv(items: &[InventoryItemDto]) -> String {
        InventoryRepository::export_items_csv(items)
    }

    pub fn export_items_xlsx(items: &[InventoryItemDto]) -> Result<Vec<u8>, EngineError> {
        crate::exports::export_items_xlsx(items)
    }
}
