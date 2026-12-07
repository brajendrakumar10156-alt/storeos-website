//! Top-level `SalesChannelService` facade unifying CRUD, selector/upsert batches,
//! lifecycle soft-delete/restore, and cross-module link synchronization.

use crate::crud_service::SalesChannelCrudService;
use crate::lifecycle_service::SalesChannelLifecycleService;
use crate::links_service::SalesChannelLinksService;
use crate::models::{
    CreateSalesChannelInput, SalesChannelDto, SalesChannelFilter, SalesChannelSelector,
    SyncChannelLinksInput, SyncChannelLinksOutcome, UpdateSalesChannelInput,
    UpsertSalesChannelInput,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    ApiKeyId, EngineError, LocationId, PaginatedResponse, ProductId, RequestContext, SalesChannelId,
};

pub struct SalesChannelService;

impl SalesChannelService {
    pub async fn create_sales_channel(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateSalesChannelInput,
        now_ms: i64,
    ) -> Result<SalesChannelDto, EngineError> {
        SalesChannelCrudService::create_sales_channel(store, sink, ctx, req, now_ms).await
    }

    pub async fn create_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateSalesChannelInput>,
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        SalesChannelCrudService::create_sales_channels(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn create_default_sales_channel(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        default_input: Option<CreateSalesChannelInput>,
        now_ms: i64,
    ) -> Result<SalesChannelDto, EngineError> {
        SalesChannelCrudService::create_default_sales_channel(
            store,
            sink,
            ctx,
            default_input,
            now_ms,
        )
        .await
    }

    pub async fn retrieve_sales_channel(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &SalesChannelId,
        with_deleted: bool,
        include_links: bool,
    ) -> Result<SalesChannelDto, EngineError> {
        SalesChannelCrudService::retrieve_sales_channel(
            store,
            ctx,
            id,
            with_deleted,
            include_links,
        )
        .await
    }

    pub async fn list_sales_channels(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: SalesChannelFilter,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        SalesChannelCrudService::list_sales_channels(store, ctx, filter).await
    }

    pub async fn list_and_count_sales_channels(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: SalesChannelFilter,
    ) -> Result<PaginatedResponse<SalesChannelDto>, EngineError> {
        SalesChannelCrudService::list_and_count_sales_channels(store, ctx, filter).await
    }

    pub async fn update_sales_channel(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &SalesChannelId,
        req: UpdateSalesChannelInput,
        now_ms: i64,
    ) -> Result<SalesChannelDto, EngineError> {
        SalesChannelCrudService::update_sales_channel(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn update_by_selector(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        selector: SalesChannelSelector,
        req: UpdateSalesChannelInput,
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        SalesChannelCrudService::update_by_selector(store, sink, ctx, selector, req, now_ms).await
    }

    pub async fn upsert_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertSalesChannelInput>,
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        SalesChannelCrudService::upsert_sales_channels(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn soft_delete_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<Vec<SalesChannelId>, EngineError> {
        SalesChannelLifecycleService::soft_delete_sales_channels(store, sink, ctx, ids, now_ms)
            .await
    }

    pub async fn restore_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        SalesChannelLifecycleService::restore_sales_channels(store, sink, ctx, ids, now_ms).await
    }

    pub async fn delete_sales_channels_permanent(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        SalesChannelLifecycleService::delete_sales_channels_permanent(
            store, sink, ctx, ids, now_ms,
        )
        .await
    }

    pub async fn sync_products(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        input: SyncChannelLinksInput<ProductId>,
        now_ms: i64,
    ) -> Result<SyncChannelLinksOutcome, EngineError> {
        SalesChannelLinksService::sync_products(store, sink, ctx, sales_channel_id, input, now_ms)
            .await
    }

    pub async fn sync_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        input: SyncChannelLinksInput<LocationId>,
        now_ms: i64,
    ) -> Result<SyncChannelLinksOutcome, EngineError> {
        SalesChannelLinksService::sync_locations(store, sink, ctx, sales_channel_id, input, now_ms)
            .await
    }

    pub async fn assert_channel_enabled_for_publishable_key(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        api_key_id: &ApiKeyId,
        sales_channel_id: &SalesChannelId,
    ) -> Result<(), EngineError> {
        SalesChannelLinksService::assert_channel_enabled_for_publishable_key(
            store,
            ctx,
            api_key_id,
            sales_channel_id,
        )
        .await
    }
}
