//! Admin Stock Locations, Fulfillment Set Links, Pincode Service Zones, Geo/Geofences & Holiday EDD SLA routes.

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::{clamp_page_size, exec_json, filtered_page_json};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_kernel::types::{LocationId, UlidId};
use storeos_stock_location::{
    CreateStockLocationInput, ServiceZoneRuleInput, SetLocationGeofenceInput,
    StockLocationFilter, StockLocationHolidayInput, StockLocationService, UpdateStockLocationInput,
    WEEKLY_OFF_SUN,
};

pub fn admin_stock_locations_router() -> Router<AppState> {
    Router::new()
        .route("/admin/stock-locations", get(list_locations_handler).post(create_location_handler))
        .route("/admin/stock-locations/{id}", get(get_location_handler).patch(update_location_handler).delete(delete_location_handler))
        .route("/admin/stock-locations/{id}/restore", post(restore_location_handler))
        .route("/admin/stock-locations/{id}/fulfillment-sets", post(link_fulfillment_sets_handler))
        .route("/admin/stock-locations/{id}/service-zones", get(list_service_zones_handler).put(upsert_service_zones_handler))
        .route("/admin/stock-locations/{id}/geo", get(get_location_geo_handler))
        .route("/admin/stock-locations/{id}/geofence", put(set_location_geofence_handler))
        .route("/admin/stock-locations/{id}/holidays", get(list_holidays_handler).post(upsert_holiday_handler))
        .route("/admin/stock-locations/{id}/edd", get(compute_edd_handler))
}

#[derive(Debug, Default, Deserialize)]
struct LocListQuery { pub q: Option<String>, pub include_address: Option<bool>, pub with_deleted: Option<bool>, pub take: Option<u32>, pub skip: Option<u64> }

async fn list_locations_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<LocListQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("stock_location", "read")?;
        let ps = clamp_page_size(q.take)?;
        let filter = StockLocationFilter {
            q: q.q.filter(|s| !s.trim().is_empty()),
            include_address: q.include_address.unwrap_or(true),
            with_deleted: q.with_deleted.unwrap_or(false),
            take: Some(u32::from(ps.get())),
            skip: q.skip.unwrap_or(0),
            ..Default::default()
        };
        let pg = StockLocationService::list_and_count_stock_locations(env.store(), &admin.ctx, filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn create_location_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateStockLocationInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "create")?;
        let dto = StockLocationService::create_stock_location(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_location_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("stock_location", "read")?;
        let lid = LocationId::parse(&id)?;
        let dto = StockLocationService::retrieve_stock_location(env.store(), &admin.ctx, &lid, false, true).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_location_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateStockLocationInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "update")?;
        let lid = LocationId::parse(&id)?;
        let dto = StockLocationService::update_stock_location(env.store(), &env.event_sink, &admin.ctx, &lid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_location_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "delete")?;
        let lid = LocationId::parse(&id)?;
        let out = StockLocationService::soft_delete_stock_locations(env.store(), &env.event_sink, &admin.ctx, &[lid], env.now_ms()).await?;
        Ok(json!({ "deleted": out }))
    })).await
}

async fn restore_location_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "update")?;
        let lid = LocationId::parse(&id)?;
        let out = StockLocationService::restore_stock_locations(env.store(), &env.event_sink, &admin.ctx, &[lid], env.now_ms()).await?;
        Ok(json!({ "restored": out }))
    })).await
}

#[derive(Debug, Deserialize)]
struct FulfillmentSetsBody { pub fulfillment_set_ids: Vec<UlidId> }

async fn link_fulfillment_sets_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<FulfillmentSetsBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "update")?;
        let lid = LocationId::parse(&id)?;
        StockLocationService::link_fulfillment_sets(env.store(), &env.event_sink, &admin.ctx, &lid, &body.fulfillment_set_ids, env.now_ms()).await?;
        Ok(json!({ "linked": true }))
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct ZoneQuery { pub country_code: Option<String> }

async fn list_service_zones_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<ZoneQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("stock_location", "read")?;
        let lid = LocationId::parse(&id)?;
        let out = StockLocationService::list_service_zones(env.store(), &admin.ctx, &[lid], q.country_code.as_deref(), true).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpsertZonesBody { pub rules: Vec<ServiceZoneRuleInput>, pub replace_existing: bool }

async fn upsert_service_zones_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<UpsertZonesBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "update")?;
        let lid = LocationId::parse(&id)?;
        let out = StockLocationService::upsert_service_zones(env.store(), &env.event_sink, &admin.ctx, &lid, body.rules, body.replace_existing, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn get_location_geo_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("stock_location", "read")?;
        let lid = LocationId::parse(&id)?;
        let dto = StockLocationService::get_location_geo(env.store(), &admin.ctx, &lid).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn set_location_geofence_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<SetLocationGeofenceInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "update")?;
        let lid = LocationId::parse(&id)?;
        let dto = StockLocationService::set_location_geofence(env.store(), &env.event_sink, &admin.ctx, &lid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct HolidayQuery { pub from_yyyymmdd: Option<i32>, pub to_yyyymmdd: Option<i32> }

async fn list_holidays_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<HolidayQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("stock_location", "read")?;
        let lid = LocationId::parse(&id)?;
        let out = StockLocationService::list_location_holidays(env.store(), &admin.ctx, Some(&lid), q.from_yyyymmdd, q.to_yyyymmdd).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn upsert_holiday_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut input): Json<StockLocationHolidayInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("stock_location", "update")?;
        input.stock_location_id = Some(LocationId::parse(&id)?);
        let dto = StockLocationService::upsert_location_holiday(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct EddQuery {
    pub placed_ms: Option<i64>,
    pub half_day_cutoff_hour_ist: Option<u8>,
    pub weekly_off_mask: Option<u8>,
    pub min_transit_days: Option<u16>,
    pub max_transit_days: Option<u16>,
}

async fn compute_edd_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<EddQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("stock_location", "read")?;
        let lid = LocationId::parse(&id)?;
        let win = StockLocationService::compute_location_promised_edd(
            env.store(), &admin.ctx, &lid, q.placed_ms.unwrap_or_else(|| env.now_ms()),
            q.half_day_cutoff_hour_ist, q.weekly_off_mask.unwrap_or(WEEKLY_OFF_SUN),
            q.min_transit_days.unwrap_or(1), q.max_transit_days.unwrap_or(3),
        ).await?;
        to_filtered_api_value(&admin.ctx, &win, &[])
    })).await
}
