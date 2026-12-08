//! Super-Admin 4-Pillar `SwitchFlipRouter`, Proactive `PlatformQuotaDetector`
//! & Sanitized `HeavyJobRunner` Dispatch Routes (`/platform/runtime/*`, `/platform/heavy-jobs`).

use crate::gateway::auth_extractors_ops::PlatformAdminCtx;
use crate::gateway::envelope::{ApiError, ApiResponse};
use crate::runtime::switch_router::UpdateRuntimeSwitchInput;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{EngineError, ShopId, UlidId};

pub fn platform_router() -> Router<AppState> {
    let r = Router::new()
        .route("/platform/runtime/quota-status", get(quota_status_handler))
        .route("/platform/runtime/switch", post(flip_runtime_switch_handler))
        .route("/platform/heavy-jobs", post(enqueue_heavy_job_handler))
        .route("/platform/heavy-jobs/{id}", get(get_heavy_job_handler));

    #[cfg(feature = "surface-billing-ops")]
    let r = r
        .merge(crate::routes::platform_billing::platform_billing_router())
        .merge(crate::routes::platform_extra::platform_extra_router());

    r
}

async fn quota_status_handler(State(state): State<AppState>, plat: PlatformAdminCtx) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                plat.guard_platform_read("platform_runtime", "read")?;
                let status = env.quota_detector.evaluate_status(env.now_ms());
                serde_json::to_value(status).map_err(|e| EngineError::Permanent(e.to_string()))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn flip_runtime_switch_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Json(input): Json<UpdateRuntimeSwitchInput>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                plat.guard_platform_write("platform_runtime", "update")?;
                let updated = env
                    .switch_router
                    .flip_tier(env.store(), &env.config, input, env.now_ms())
                    .await?;
                serde_json::to_value(updated).map_err(|e| EngineError::Permanent(e.to_string()))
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
struct EnqueueHeavyJobBody {
    pub shop_id: String,
    pub job_kind: String,
    #[serde(default)]
    pub params: Value,
}

use crate::sagas::heavy_jobs::contains_secret_key;

async fn enqueue_heavy_job_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Json(body): Json<EnqueueHeavyJobBody>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                plat.guard_platform_write("platform_heavy_jobs", "create")?;
                if contains_secret_key(&body.params) {
                    return Err(EngineError::Validation {
                        code: "SECRET_IN_HEAVY_JOB_PARAMS",
                        message: "HeavyJob params must NEVER contain raw credentials or passwords"
                            .to_string(),
                    });
                }
                let clean_shop = ShopId::parse(&body.shop_id)?;
                let params_bytes = serde_json::to_vec(&body.params)
                    .map_err(|e| EngineError::Permanent(e.to_string()))?;
                let params_sha = sha256_hex(&params_bytes);
                let eff = env.effective_route().await?;
                let mode = format!("{:?}", eff.heavy_job_mode);
                let job_id = format!("hj_{}", UlidId::new());
                let now = env.now_ms();
                let exp = now + 86_400_000;
                let actor_label = format!("{:?}", plat.ctx.actor);

                env.store()
                    .exec_batch_atomic(vec![SqlStmt::new(
                        "INSERT INTO heavy_jobs (id, shop_id, job_kind, requested_by, params_sha256, dispatch_mode, job_state, r2_result_key, error_message, job_version, created_at_ms, updated_at_ms, expires_at_ms)
                         VALUES (?, ?, ?, ?, ?, ?, 'QUEUED', NULL, NULL, 1, ?, ?, ?)",
                        vec![
                            job_id.clone().into(),
                            (&clean_shop).into(),
                            body.job_kind.clone().into(),
                            actor_label.into(),
                            params_sha.clone().into(),
                            mode.clone().into(),
                            now.into(),
                            now.into(),
                            exp.into(),
                        ],
                    )])
                    .await?;

                Ok::<Value, EngineError>(json!({
                    "job_id": job_id,
                    "shop_id": clean_shop,
                    "job_kind": body.job_kind,
                    "dispatch_mode": mode,
                    "job_state": "QUEUED",
                    "params_sha256": params_sha,
                }))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::with_status(StatusCode::ACCEPTED, req_id, v, None, false, false),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn get_heavy_job_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Path(id): Path<String>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                plat.guard_platform_read("platform_heavy_jobs", "read")?;
                let row = env
                    .store()
                    .query_one_opt(
                        "SELECT id, shop_id, job_kind, requested_by, params_sha256, dispatch_mode, job_state, r2_result_key, error_message, job_version, created_at_ms, updated_at_ms, expires_at_ms
                         FROM heavy_jobs WHERE id = ? LIMIT 1",
                        vec![id.clone().into()],
                    )
                    .await?
                    .ok_or_else(|| EngineError::NotFound { entity: "heavy_job".into(), id })?;
                Ok::<Value, EngineError>(Value::Object(row))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
