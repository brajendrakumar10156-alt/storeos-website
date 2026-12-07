//! Top-level `RegionService` facade unifying country seeding, region CRUD, country/subdivision
//! lookups (`IN -> BD -> NP/PK -> South Asia/GCC -> International`), lifecycle, and provider links.

use crate::crud_service::RegionCrudService;
use crate::lifecycle_and_links::RegionLifecycleAndLinksService;
use crate::models::{
    CountryDto, CountryFilter, CreateRegionInput, RegionDto, RegionFilter, RegionSelector,
    SeedPriorityRegionsOutcome, SyncRegionPaymentProvidersInput, SyncRegionPaymentProvidersOutcome,
    UpdateRegionInput, UpsertRegionInput,
};
use crate::subdivisions::{
    list_subdivisions_for_country, lookup_india_state, CountrySubdivision, IndiaStateInfo,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, PaginatedResponse, RegionId, RequestContext};

pub struct RegionService;

impl RegionService {
    pub async fn seed_countries(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        RegionCrudService::seed_countries(store, sink, ctx, now_ms).await
    }

    pub async fn seed_priority_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        default_payment_providers: &[String],
        now_ms: i64,
    ) -> Result<SeedPriorityRegionsOutcome, EngineError> {
        RegionCrudService::seed_priority_regions(store, sink, ctx, default_payment_providers, now_ms)
            .await
    }

    pub async fn create_region(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateRegionInput,
        now_ms: i64,
    ) -> Result<RegionDto, EngineError> {
        RegionCrudService::create_region(store, sink, ctx, req, now_ms).await
    }

    pub async fn create_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateRegionInput>,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        RegionCrudService::create_regions(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn retrieve_region(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &RegionId,
        with_deleted: bool,
    ) -> Result<RegionDto, EngineError> {
        RegionCrudService::retrieve_region(store, ctx, id, with_deleted).await
    }

    pub async fn retrieve_region_by_country(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        iso_2: &str,
    ) -> Result<RegionDto, EngineError> {
        RegionCrudService::retrieve_region_by_country(store, ctx, iso_2).await
    }

    pub async fn list_regions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RegionFilter,
    ) -> Result<Vec<RegionDto>, EngineError> {
        RegionCrudService::list_regions(store, ctx, filter).await
    }

    pub async fn list_and_count_regions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RegionFilter,
    ) -> Result<PaginatedResponse<RegionDto>, EngineError> {
        RegionCrudService::list_and_count_regions(store, ctx, filter).await
    }

    pub async fn list_countries(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: CountryFilter,
    ) -> Result<Vec<CountryDto>, EngineError> {
        RegionCrudService::list_countries(store, ctx, filter).await
    }

    pub async fn list_and_count_countries(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: CountryFilter,
    ) -> Result<PaginatedResponse<CountryDto>, EngineError> {
        RegionCrudService::list_and_count_countries(store, ctx, filter).await
    }

    pub async fn update_region(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &RegionId,
        req: UpdateRegionInput,
        now_ms: i64,
    ) -> Result<RegionDto, EngineError> {
        RegionCrudService::update_region(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn update_by_selector(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        selector: RegionSelector,
        req: UpdateRegionInput,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        RegionCrudService::update_by_selector(store, sink, ctx, selector, req, now_ms).await
    }

    pub async fn upsert_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertRegionInput>,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        RegionCrudService::upsert_regions(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn soft_delete_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: Vec<RegionId>,
        protected_default_region_id: Option<&RegionId>,
        now_ms: i64,
    ) -> Result<Vec<RegionId>, EngineError> {
        RegionLifecycleAndLinksService::soft_delete_regions(
            store,
            sink,
            ctx,
            ids,
            protected_default_region_id,
            now_ms,
        )
        .await
    }

    pub async fn restore_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: Vec<RegionId>,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        RegionLifecycleAndLinksService::restore_regions(store, sink, ctx, ids, now_ms).await
    }

    pub async fn sync_payment_providers(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: SyncRegionPaymentProvidersInput,
        now_ms: i64,
    ) -> Result<SyncRegionPaymentProvidersOutcome, EngineError> {
        RegionLifecycleAndLinksService::sync_payment_providers(store, sink, ctx, req, now_ms).await
    }

    pub fn lookup_india_gst_state(code_or_iso: &str) -> Option<&'static IndiaStateInfo> {
        lookup_india_state(code_or_iso)
    }

    pub fn list_country_subdivisions(iso_2: &str) -> &'static [CountrySubdivision] {
        list_subdivisions_for_country(iso_2)
    }
}
