//! Rider Delivery Task Read, Transitions & Stop Management (`surface-commerce`) with strict 404 IDOR masking.

use crate::gateway::auth_extractors_ops::RiderCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{DeliveryTaskId, EngineError, RequestContext, RiderId};
use storeos_tracking::geo_e7::CoordE7;
use storeos_tracking::models_fleet::{DeliveryTaskDto, DeliveryTaskStatus};
use storeos_tracking::repository_tasks::TasksRepository;
use storeos_tracking::service_dispatch::DispatchService;

pub fn rider_extra_router() -> Router<AppState> {
    Router::new()
        .route("/rider/tasks/{id}", get(get_task_h))
        .route("/rider/tasks/{id}/transition", post(transition_task_h))
        .route("/rider/tasks/{id}/stops/reorder", post(reorder_stops_h))
        .route("/rider/tasks/{id}/stops/{stop_id}/skip", post(skip_stop_h))
}

#[derive(Debug, Deserialize)]
struct TransitionTaskReq { to_status: DeliveryTaskStatus, #[serde(default)] reason: Option<String> }

#[derive(Debug, Deserialize)]
struct ReorderStopsReq { lat_e7: i64, lng_e7: i64 }

#[derive(Debug, Deserialize)]
struct SkipStopReq { reason: String }

async fn load_rider_task_404(store: &dyn SqlStore, ctx: &RequestContext, rider_id: &RiderId, task_id: &DeliveryTaskId) -> Result<DeliveryTaskDto, EngineError> {
    let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "delivery_task".into(), id: task_id.to_string() })?;
    if task.assigned_rider_id.as_ref() != Some(rider_id) {
        return Err(EngineError::NotFound { entity: "delivery_task".into(), id: task_id.to_string() });
    }
    Ok(task)
}

async fn get_task_h(State(s): State<AppState>, rider: RiderCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, rider.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let tid = DeliveryTaskId::parse(&id)?;
        let task = load_rider_task_404(env.store(), &rider.ctx, &rider.rider_id, &tid).await?;
        to_filtered_api_value(&rider.ctx, &task, &[])
    })).await
}

async fn transition_task_h(State(s): State<AppState>, rider: RiderCtx, Path(id): Path<String>, Json(req): Json<TransitionTaskReq>) -> Response {
    exec_json(&s, rider.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let tid = DeliveryTaskId::parse(&id)?;
        let _ = load_rider_task_404(env.store(), &rider.ctx, &rider.rider_id, &tid).await?;
        let out = DispatchService::transition_task_status(env.store(), &env.event_sink, &rider.ctx, &tid, req.to_status, req.reason.as_deref(), env.now_ms()).await?;
        to_filtered_api_value(&rider.ctx, &out, &[])
    })).await
}

async fn reorder_stops_h(State(s): State<AppState>, rider: RiderCtx, Path(id): Path<String>, Json(req): Json<ReorderStopsReq>) -> Response {
    exec_json(&s, rider.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let tid = DeliveryTaskId::parse(&id)?;
        let _ = load_rider_task_404(env.store(), &rider.ctx, &rider.rider_id, &tid).await?;
        let coord = CoordE7::new(req.lat_e7, req.lng_e7)?;
        let out = DispatchService::reorder_stops_for_task(env.store(), &rider.ctx, &tid, coord, env.now_ms()).await?;
        to_filtered_api_value(&rider.ctx, &out, &[])
    })).await
}

async fn skip_stop_h(State(s): State<AppState>, rider: RiderCtx, Path((id, stop_id)): Path<(String, String)>, Json(req): Json<SkipStopReq>) -> Response {
    exec_json(&s, rider.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let tid = DeliveryTaskId::parse(&id)?;
        let _ = load_rider_task_404(env.store(), &rider.ctx, &rider.rider_id, &tid).await?;
        let out = DispatchService::skip_stop(env.store(), &rider.ctx, &tid, &stop_id, &req.reason, env.now_ms()).await?;
        to_filtered_api_value(&rider.ctx, &out, &[])
    })).await
}
