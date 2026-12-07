//! Public service facade (`StockLocationService`) exposing multi-tenant CRUD,
//! OCC updates, India pincode/GST godown routing, fulfillment-set links, and storefront privacy.

use crate::crud_service::StockLocationCrudService;
use crate::geo_ops::{
    get_location_geo, set_location_geofence, SetLocationGeofenceInput, StockLocationGeoDto,
};
use crate::lifecycle_service::StockLocationLifecycleService;
use crate::routing_geo::{
    resolve_nearest_dark_stores, GeoDarkStoreCandidate, ResolveGeoDestinationInput,
};
use crate::routing_service::{
    guard_location_read, redact_location_for_storefront, StockLocationRoutingService,
};
use crate::models::{
    CreateStockLocationInput, PublicPickupLocationDto, ResolveDestinationInput, ResolvedGodownDto,
    ServiceZoneRuleInput, StockLocationAddressDto, StockLocationAddressInput, StockLocationDto,
    StockLocationFilter, StockLocationServiceZoneDto, UpdateStockLocationInput,
    UpsertStockLocationInput,
};
use crate::repository::StockLocationRepository;
use crate::sla::{
    compute_location_promised_edd, list_location_holidays, upsert_location_holiday,
    PromisedSlaWindow, StockLocationHolidayDto, StockLocationHolidayInput,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, LocationId, PaginatedResponse, RequestContext, SalesChannelId,
    StockLocationAddressId, UlidId,
};
use storeos_mod_common::{guard_read, is_storefront_actor, normalize_limit_offset};

pub struct StockLocationService;

impl StockLocationService {
    pub async fn create_stock_location(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateStockLocationInput,
        now_ms: i64,
    ) -> Result<StockLocationDto, EngineError> {
        StockLocationCrudService::create_stock_location(store, sink, ctx, req, now_ms).await
    }

    pub async fn create_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateStockLocationInput>,
        now_ms: i64,
    ) -> Result<Vec<StockLocationDto>, EngineError> {
        StockLocationCrudService::create_stock_locations(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn upsert_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertStockLocationInput>,
        now_ms: i64,
    ) -> Result<Vec<StockLocationDto>, EngineError> {
        StockLocationCrudService::upsert_stock_locations(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn retrieve_stock_location(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &LocationId,
        with_deleted: bool,
        include_address: bool,
    ) -> Result<StockLocationDto, EngineError> {
        guard_location_read(ctx)?;
        let storefront = is_storefront_actor(&ctx.actor);
        let effective_with_deleted = if storefront { false } else { with_deleted };
        let mut dto = StockLocationRepository::find_by_id(
            store,
            &ctx.shop_id,
            id,
            effective_with_deleted,
            include_address,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "stock_location".to_string(),
            id: id.to_string(),
        })?;
        if storefront {
            if dto.is_private {
                return Err(EngineError::NotFound {
                    entity: "stock_location".to_string(),
                    id: id.to_string(),
                });
            }
            redact_location_for_storefront(&mut dto);
        }
        Ok(dto)
    }

    pub async fn list_stock_locations(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: StockLocationFilter,
    ) -> Result<Vec<StockLocationDto>, EngineError> {
        Ok(Self::list_and_count_stock_locations(store, ctx, filter)
            .await?
            .items)
    }

    pub async fn list_and_count_stock_locations(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        mut filter: StockLocationFilter,
    ) -> Result<PaginatedResponse<StockLocationDto>, EngineError> {
        guard_location_read(ctx)?;
        let storefront = is_storefront_actor(&ctx.actor);
        if storefront {
            filter.is_private = Some(false);
            filter.with_deleted = false;
        }
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        let (mut items, count) = StockLocationRepository::list_and_count_locations(
            store,
            &ctx.shop_id,
            &filter,
            limit,
            offset,
        )
        .await?;
        if storefront {
            for loc in &mut items {
                redact_location_for_storefront(loc);
            }
        }
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn update_stock_location(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &LocationId,
        req: UpdateStockLocationInput,
        now_ms: i64,
    ) -> Result<StockLocationDto, EngineError> {
        StockLocationCrudService::update_stock_location(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn update_address(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        address_id: &StockLocationAddressId,
        req: StockLocationAddressInput,
        expected_version: Option<i64>,
        now_ms: i64,
    ) -> Result<StockLocationAddressDto, EngineError> {
        StockLocationCrudService::update_address(
            store,
            sink,
            ctx,
            address_id,
            req,
            expected_version,
            now_ms,
        )
        .await
    }

    pub async fn soft_delete_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[LocationId],
        now_ms: i64,
    ) -> Result<Vec<LocationId>, EngineError> {
        StockLocationLifecycleService::soft_delete_stock_locations(store, sink, ctx, ids, now_ms)
            .await
    }

    pub async fn restore_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[LocationId],
        now_ms: i64,
    ) -> Result<Vec<LocationId>, EngineError> {
        StockLocationLifecycleService::restore_stock_locations(store, sink, ctx, ids, now_ms).await
    }

    pub async fn delete_permanent_stock_location(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &LocationId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        StockLocationLifecycleService::delete_permanent_stock_location(
            store, sink, ctx, id, now_ms,
        )
        .await
    }

    pub async fn link_fulfillment_sets(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        location_id: &LocationId,
        fulfillment_set_ids: &[UlidId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        StockLocationLifecycleService::link_fulfillment_sets(
            store,
            sink,
            ctx,
            location_id,
            fulfillment_set_ids,
            now_ms,
        )
        .await
    }

    pub async fn unlink_fulfillment_sets(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        location_id: &LocationId,
        fulfillment_set_ids: &[UlidId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        StockLocationLifecycleService::unlink_fulfillment_sets(
            store,
            sink,
            ctx,
            location_id,
            fulfillment_set_ids,
            now_ms,
        )
        .await
    }

    pub async fn upsert_service_zones(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        location_id: &LocationId,
        rules: Vec<ServiceZoneRuleInput>,
        replace_existing: bool,
        now_ms: i64,
    ) -> Result<Vec<StockLocationServiceZoneDto>, EngineError> {
        StockLocationRoutingService::upsert_service_zones(
            store,
            sink,
            ctx,
            location_id,
            rules,
            replace_existing,
            now_ms,
        )
        .await
    }

    pub async fn list_service_zones(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        location_ids: &[LocationId],
        country_code: Option<&str>,
        active_only: bool,
    ) -> Result<Vec<StockLocationServiceZoneDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "stock_location", "read")?;
        StockLocationRepository::list_service_zones_for_locations(
            store,
            &ctx.shop_id,
            location_ids,
            country_code,
            active_only,
        )
        .await
    }

    pub async fn resolve_locations_for_destination(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        req: &ResolveDestinationInput,
    ) -> Result<Vec<ResolvedGodownDto>, EngineError> {
        StockLocationRoutingService::resolve_locations_for_destination(store, ctx, req).await
    }

    pub async fn list_public_pickup_locations(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        country_code: Option<&str>,
        sales_channel_id: Option<SalesChannelId>,
    ) -> Result<Vec<PublicPickupLocationDto>, EngineError> {
        StockLocationRoutingService::list_public_pickup_locations(
            store,
            ctx,
            country_code,
            sales_channel_id,
        )
        .await
    }

    pub async fn set_location_geofence(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        location_id: &LocationId,
        input: SetLocationGeofenceInput,
        now_ms: i64,
    ) -> Result<StockLocationGeoDto, EngineError> {
        set_location_geofence(store, sink, ctx, location_id, input, now_ms).await
    }

    pub async fn get_location_geo(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        location_id: &LocationId,
    ) -> Result<StockLocationGeoDto, EngineError> {
        get_location_geo(store, ctx, location_id).await
    }

    pub async fn resolve_nearest_dark_stores(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: &ResolveGeoDestinationInput,
    ) -> Result<Vec<GeoDarkStoreCandidate>, EngineError> {
        resolve_nearest_dark_stores(store, ctx, input).await
    }

    pub async fn upsert_location_holiday(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: StockLocationHolidayInput,
        now_ms: i64,
    ) -> Result<StockLocationHolidayDto, EngineError> {
        upsert_location_holiday(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_location_holidays(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        stock_location_id: Option<&LocationId>,
        from_yyyymmdd: Option<i32>,
        to_yyyymmdd: Option<i32>,
    ) -> Result<Vec<StockLocationHolidayDto>, EngineError> {
        list_location_holidays(store, ctx, stock_location_id, from_yyyymmdd, to_yyyymmdd).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn compute_location_promised_edd(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        location_id: &LocationId,
        placed_ms: i64,
        half_day_cutoff_hour_ist: Option<u8>,
        weekly_off_mask: u8,
        min_transit_days: u16,
        max_transit_days: u16,
    ) -> Result<PromisedSlaWindow, EngineError> {
        compute_location_promised_edd(
            store,
            ctx,
            location_id,
            placed_ms,
            half_day_cutoff_hour_ist,
            weekly_off_mask,
            min_transit_days,
            max_transit_days,
        )
        .await
    }
}
