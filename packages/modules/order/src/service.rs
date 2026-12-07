//! `OrderModuleService` facade (Part 1: placement, drafts, lifecycle, fulfillment/RTO sync,
//! and versioned `OrderChange` operations) (`storeos-order`).

use crate::inputs::{
    AddOrderChangeActionInput, BeginOrderChangeInput, CancelOrderInput, CreateDraftOrderInput,
    PlaceOrderFromCartInput, ScanToPackInput, SyncShipmentRtoInput,
};
use crate::models::{HydratedOrderDto, HydratedOrderGroupDto};
use crate::models_ops::{OrderChangeDto, OrderChangePreviewDto, OrderChangeStatus};
use crate::service_changes::OrderChangesService;
use crate::service_drafts::OrderDraftsService;
use crate::service_fulfillment_sync::OrderFulfillmentSyncService;
use crate::service_lifecycle::OrderLifecycleService;
use crate::service_placement::OrderPlacementService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, GstInvoiceId, OrderChangeId, OrderId, RequestContext,
};

pub struct OrderModuleService;

impl OrderModuleService {
    pub async fn place_order_from_cart_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: PlaceOrderFromCartInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedOrderGroupDto, EngineError> {
        OrderPlacementService::place_order_from_cart_occ(
            store, sink, ctx, input, guest_session_token, now_ms,
        )
        .await
    }

    pub async fn create_draft_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateDraftOrderInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderDraftsService::create_draft_order(store, sink, ctx, input, now_ms).await
    }

    pub async fn convert_draft_to_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderDraftsService::convert_draft_to_order(store, sink, ctx, order_id, expected_version, now_ms)
            .await
    }

    pub async fn expire_stale_unconfirmed_orders(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<Vec<OrderId>, EngineError> {
        OrderDraftsService::expire_stale_unconfirmed_orders(store, sink, ctx, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn approve_or_hold_b2b_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        approve: bool,
        reason: Option<String>,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderLifecycleService::approve_or_hold_b2b_order(
            store, sink, ctx, order_id, expected_version, approve, reason, now_ms,
        )
        .await
    }

    pub async fn set_order_locked(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        is_locked: bool,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderLifecycleService::set_order_locked(
            store, sink, ctx, order_id, expected_version, is_locked, now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn close_invoicing_or_attach_invoice(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        invoice_id: Option<GstInvoiceId>,
        close_invoicing: bool,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderLifecycleService::close_invoicing_or_attach_invoice(
            store, sink, ctx, order_id, expected_version, invoice_id, close_invoicing, now_ms,
        )
        .await
    }

    pub async fn scan_to_pack_verify_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ScanToPackInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderLifecycleService::scan_to_pack_verify_occ(store, sink, ctx, input, now_ms).await
    }

    pub async fn complete_or_archive_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        archive_reason: Option<String>,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderLifecycleService::complete_or_archive_order(
            store, sink, ctx, order_id, expected_version, archive_reason, now_ms,
        )
        .await
    }

    pub async fn sync_shipment_or_rto_status(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SyncShipmentRtoInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderFulfillmentSyncService::sync_shipment_or_rto_status(store, sink, ctx, input, now_ms)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn swap_cod_to_upi_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        raw_swap_token: &str,
        payment_reference: Option<String>,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderFulfillmentSyncService::swap_cod_to_upi_occ(
            store, sink, ctx, order_id, expected_version, raw_swap_token, payment_reference, now_ms,
        )
        .await
    }

    pub async fn cancel_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CancelOrderInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderFulfillmentSyncService::cancel_order(store, sink, ctx, input, now_ms).await
    }

    pub async fn begin_order_change(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: BeginOrderChangeInput,
        now_ms: i64,
    ) -> Result<OrderChangeDto, EngineError> {
        OrderChangesService::begin_order_change(store, sink, ctx, input, now_ms).await
    }

    pub async fn add_change_action(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AddOrderChangeActionInput,
        now_ms: i64,
    ) -> Result<OrderChangeDto, EngineError> {
        OrderChangesService::add_change_action(store, sink, ctx, input, now_ms).await
    }

    pub async fn preview_order_change(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        order_change_id: &OrderChangeId,
    ) -> Result<OrderChangePreviewDto, EngineError> {
        OrderChangesService::preview_order_change(store, ctx, order_change_id).await
    }

    pub async fn confirm_order_change(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_change_id: &OrderChangeId,
        expected_order_version: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderChangesService::confirm_order_change(
            store, sink, ctx, order_change_id, expected_order_version, now_ms,
        )
        .await
    }

    pub async fn decline_or_cancel_change(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_change_id: &OrderChangeId,
        target: OrderChangeStatus,
        reason: Option<String>,
        now_ms: i64,
    ) -> Result<OrderChangeDto, EngineError> {
        OrderChangesService::decline_or_cancel_change(
            store, sink, ctx, order_change_id, target, reason, now_ms,
        )
        .await
    }

    pub async fn revert_last_version(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderChangesService::revert_last_version(store, sink, ctx, order_id, expected_version, now_ms)
            .await
    }
}
