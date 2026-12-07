//! Delivery Rider Fleet Routes (`/rider/shifts/*`, `/rider/tasks/{id}/gps|pod`, `/rider/orders/{id}/cod-swap`).

use crate::adapters::lock_store::OwnedLocalLockStore;
use crate::gateway::auth_extractors_ops::RiderCtx;
use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse};
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::rc::Rc;
use storeos_kernel::types::{
    Actor, CurrencyCode, DeliveryTaskId, EngineError, FulfillmentId, LocationId, OrderId, Paise,
    RequestContext, SubscriptionState,
};
use storeos_mod_common::guards::guard_write;
use storeos_order::OrderModuleService;
use storeos_tracking::geo_e7::CoordE7;
use storeos_tracking::hub_coalescer::CoalescerState;
use storeos_tracking::models_fleet::CodSettlementMode;
use storeos_tracking::models_telemetry::{CompleteTaskPodInput, StartShiftInput, TrackPingInput};
use storeos_tracking::service_dispatch::DispatchService;
use storeos_tracking::service_fleet::FleetService;
use storeos_tracking::service_telemetry::{LiveTelemetrySession, TelemetryService};

pub fn rider_router() -> Router<AppState> {
    Router::new()
        .route("/rider/shifts/start", post(rider_start_shift_handler))
        .route("/rider/shifts/end", post(rider_end_shift_handler))
        .route("/rider/tasks/{id}/gps", post(rider_gps_ping_handler))
        .route("/rider/tasks/{id}/pod", post(rider_complete_pod_handler))
        .route("/rider/orders/{id}/cod-swap", post(rider_cod_swap_handler))
}

#[derive(Debug, Deserialize)]
struct StartShiftBody {
    pub stock_location_id: String,
    pub vehicle_id: Option<String>,
    pub lat_e7: Option<i64>,
    pub lng_e7: Option<i64>,
}

async fn rider_start_shift_handler(
    State(state): State<AppState>,
    rider: RiderCtx,
    Json(body): Json<StartShiftBody>,
) -> Response {
    let req_id = rider.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let start_coord = match (body.lat_e7, body.lng_e7) {
                    (Some(lat), Some(lng)) => Some(CoordE7::new(lat, lng)?),
                    _ => None,
                };
                let shift = FleetService::start_shift(
                    env.store(),
                    &rider.ctx,
                    StartShiftInput {
                        rider_id: rider.rider_id.clone(),
                        vehicle_id: body.vehicle_id,
                        stock_location_id: LocationId::parse(&body.stock_location_id)?,
                        start_coord,
                    },
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&rider.ctx, &shift, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct EndShiftBody {
    pub shift_id: String,
}

async fn rider_end_shift_handler(
    State(state): State<AppState>,
    rider: RiderCtx,
    Json(body): Json<EndShiftBody>,
) -> Response {
    let req_id = rider.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let shift =
                    FleetService::end_shift(env.store(), &rider.ctx, &body.shift_id, env.now_ms())
                        .await?;
                to_filtered_api_value(&rider.ctx, &shift, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct RiderGpsBody {
    pub lat_e7: i64,
    pub lng_e7: i64,
    pub speed_cms: i64,
    pub heading_deg: i64,
    pub accuracy_m: i64,
    pub battery_pct: i64,
    #[serde(default)]
    pub is_mock_location: bool,
    pub seq_no: i64,
    pub recorded_at_ms: i64,
}

async fn rider_gps_ping_handler(
    State(state): State<AppState>,
    rider: RiderCtx,
    Path(id): Path<String>,
    Json(body): Json<RiderGpsBody>,
) -> Response {
    let req_id = rider.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let task_id = DeliveryTaskId::parse(&id)?;
                let rl = OwnedLocalLockStore(Rc::clone(&env));
                let mut coalescer = CoalescerState::default();
                let ping = TelemetryService::ingest_gps_ping(
                    env.store(),
                    &rl,
                    &env.event_sink,
                    LiveTelemetrySession {
                        hub: None,
                        coalescer: &mut coalescer,
                    },
                    &rider.ctx,
                    &task_id,
                    TrackPingInput {
                        coord: CoordE7::new(body.lat_e7, body.lng_e7)?,
                        speed_cms: body.speed_cms,
                        heading_deg: body.heading_deg,
                        accuracy_m: body.accuracy_m,
                        battery_pct: body.battery_pct,
                        is_mock_location: body.is_mock_location,
                        seq_no: body.seq_no,
                        recorded_at_ms: body.recorded_at_ms,
                    },
                )
                .await?;
                to_filtered_api_value(&rider.ctx, &ping, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct CompletePodBody {
    pub stop_id: Option<String>,
    pub otp_attempt: Option<String>,
    pub pod_photo_url: Option<String>,
    pub pod_signature_ref: Option<String>,
    pub cod_collected_minor: Option<i64>,
    pub cod_settlement_mode: Option<CodSettlementMode>,
}

async fn rider_complete_pod_handler(
    State(state): State<AppState>,
    rider: RiderCtx,
    Path(id): Path<String>,
    Json(body): Json<CompletePodBody>,
) -> Response {
    let req_id = rider.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let task_id = DeliveryTaskId::parse(&id)?;
                let out = DispatchService::complete_task_pod(
                    env.store(),
                    &env.event_sink,
                    &rider.ctx,
                    CompleteTaskPodInput {
                        task_id,
                        stop_id: body.stop_id,
                        otp_attempt: body.otp_attempt,
                        pod_photo_url: body.pod_photo_url,
                        pod_signature_ref: body.pod_signature_ref,
                        pod_coord: None,
                        cod_collected_minor: Paise(body.cod_collected_minor.unwrap_or(0)),
                        cod_settlement_mode: body.cod_settlement_mode.unwrap_or_default(),
                    },
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&rider.ctx, &out, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct CodSwapBody {
    pub expected_version: i64,
    pub raw_swap_token: String,
    pub payment_reference: Option<String>,
}

async fn rider_cod_swap_handler(
    State(state): State<AppState>,
    rider: RiderCtx,
    Path(id): Path<String>,
    Json(body): Json<CodSwapBody>,
) -> Response {
    let req_id = rider.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                guard_write(&rider.ctx, &rider.ctx.shop_id, "delivery_task", "update")?;
                let ord_id = OrderId::parse(&id)?;
                let task_row = env
                    .store()
                    .query_one_opt(
                        "SELECT fulfillment_id FROM delivery_tasks WHERE shop_id = ? AND order_id = ? AND assigned_rider_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                        vec![
                            (&rider.ctx.shop_id).into(),
                            (&ord_id).into(),
                            (&rider.rider_id).into(),
                        ],
                    )
                    .await?
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "delivery_task".to_string(),
                        id: ord_id.to_string(),
                    })?;
                let fid_str = task_row
                    .get("fulfillment_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| EngineError::Permanent("Missing fulfillment_id on task".into()))?;
                let fid = FulfillmentId::parse(fid_str)?;

                // Task ownership verified -> execute scoped swap (order:update never exposed to Rider JWT)
                let swap_ctx = RequestContext::try_new(
                    rider.ctx.shop_id.clone(),
                    Actor::SystemJob {
                        shop_id: Some(rider.ctx.shop_id.clone()),
                        job_name: "rider_cod_swap".to_string(),
                    },
                    CurrencyCode::INR,
                    SubscriptionState::Active,
                )?;
                let now_ms = env.now_ms();
                let swapped = OrderModuleService::swap_cod_to_upi_occ(
                    env.store(),
                    &env.event_sink,
                    &swap_ctx,
                    &ord_id,
                    body.expected_version,
                    &body.raw_swap_token,
                    body.payment_reference,
                    now_ms,
                )
                .await?;
                let _ = DispatchService::sync_cod_swapped_to_upi(
                    env.store(),
                    &env.event_sink,
                    &rider.ctx,
                    &fid,
                    now_ms,
                )
                .await?;
                Ok::<Value, EngineError>(json!({
                    "order": swapped.order,
                    "cod_swapped_fulfillment_id": fid,
                }))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
