//! Signed Ingress Webhooks (`/webhooks/*`) using `WebhookRawBytes` pre-parse
//! raw-byte HMAC-SHA256 verification, `±300s` replay window, rotated backup secret support,
//! and idempotent deduplication.

use crate::gateway::actor_helpers::header_str;
use crate::gateway::auth_extractors_ops::WebhookRawBytes;
use crate::gateway::envelope::{ApiError, ApiResponse};
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlValue};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::security::hmac::verify_hmac_sha256_hex;
use storeos_kernel::types::{EngineError, LinearizableKey, ShopId};

const WEBHOOK_REPLAY_WINDOW_SECS: u64 = 300;
const ROTATED_WEBHOOK_SECRET_BACKUP: &str = "storeos_rotated_backup_webhook_key_2026";

pub fn webhooks_router() -> Router<AppState> {
    Router::new()
        .route("/webhooks/internal/heavy-job", post(heavy_job_callback_handler))
        .route("/webhooks/payment/{provider}", post(payment_webhook_handler))
        .route(
            "/webhooks/logistics/{provider}",
            post(logistics_webhook_handler),
        )
        .route("/webhooks/mailbox/{provider}", post(mailbox_webhook_handler))
        .route(
            "/webhooks/platform-billing/{provider}",
            post(platform_billing_webhook_handler),
        )
}

fn verify_signed_webhook_payload(
    headers: &HeaderMap,
    raw_body: &[u8],
    primary_secret: &str,
    now_ms: i64,
) -> Result<i64, EngineError> {
    let ts_raw = header_str(headers, "x-webhook-timestamp").ok_or_else(|| {
        EngineError::Unauthorized("Missing x-webhook-timestamp header".to_string())
    })?;
    let ts_secs = ts_raw
        .trim()
        .parse::<i64>()
        .map_err(|_| EngineError::Unauthorized("Invalid x-webhook-timestamp".to_string()))?;
    let now_secs = now_ms.div_euclid(1_000);
    if ts_secs.abs_diff(now_secs) > WEBHOOK_REPLAY_WINDOW_SECS {
        return Err(EngineError::Unauthorized(
            "Webhook timestamp outside +-300s replay window".to_string(),
        ));
    }

    let sig_hdr = header_str(headers, "x-webhook-signature").ok_or_else(|| {
        EngineError::Unauthorized("Missing x-webhook-signature header".to_string())
    })?;
    let sig_hex = sig_hdr
        .trim()
        .strip_prefix("sha256=")
        .or_else(|| sig_hdr.trim().strip_prefix("v1="))
        .unwrap_or(sig_hdr.trim());

    let mut signed_msg = format!("{ts_secs}.").into_bytes();
    signed_msg.extend_from_slice(raw_body);

    let candidates = [primary_secret, ROTATED_WEBHOOK_SECRET_BACKUP];
    let mut matched = false;
    for candidate in candidates {
        if !candidate.is_empty()
            && verify_hmac_sha256_hex(candidate.as_bytes(), &signed_msg, sig_hex).is_ok()
        {
            matched = true;
        }
    }
    if !matched {
        return Err(EngineError::Unauthorized(
            "Webhook HMAC signature verification failed".to_string(),
        ));
    }
    Ok(ts_secs)
}

#[derive(Debug, Deserialize)]
struct HeavyJobCallbackBody {
    pub job_id: String,
    pub shop_id: String,
    pub status: String,
    pub r2_result_key: Option<String>,
    pub error_message: Option<String>,
}

async fn heavy_job_callback_handler(
    State(state): State<AppState>,
    raw: WebhookRawBytes,
) -> Response {
    let req_id = raw.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let now = env.now_ms();
                verify_signed_webhook_payload(
                    &raw.headers,
                    &raw.raw_body,
                    env.webhook_secret.expose_secret(),
                    now,
                )?;

                let body: HeavyJobCallbackBody = serde_json::from_slice(&raw.raw_body).map_err(|e| {
                    EngineError::Validation {
                        code: "INVALID_WEBHOOK_JSON",
                        message: format!("Malformed heavy-job callback JSON: {e}"),
                    }
                })?;

                let shop_id = ShopId::parse(&body.shop_id)?;
                let target_state = body.status.trim().to_ascii_uppercase();
                if !matches!(target_state.as_str(), "COMPLETED" | "FAILED") {
                    return Err(EngineError::Validation {
                        code: "INVALID_HEAVY_JOB_STATUS",
                        message: "HeavyJob callback status must be COMPLETED or FAILED".to_string(),
                    });
                }
                if let Some(ref key) = body.r2_result_key
                    && (key.contains("..") || key.trim().is_empty())
                {
                    return Err(EngineError::Validation {
                        code: "INVALID_RESULT_KEY",
                        message: "Result object key must not contain path traversal".to_string(),
                    });
                }

                let safe_err = body
                    .error_message
                    .map(|m| m.chars().take(240).collect::<String>());
                let res = env
                    .store()
                    .exec_batch_atomic(vec![SqlStmt::new(
                        "UPDATE heavy_jobs
                         SET job_state = ?,
                             r2_result_key = COALESCE(?, r2_result_key),
                             error_message = ?,
                             job_version = job_version + 1,
                             updated_at_ms = ?
                         WHERE id = ? AND shop_id = ?
                         RETURNING id, shop_id, job_state, r2_result_key, error_message",
                        vec![
                            target_state.into(),
                            body.r2_result_key
                                .as_deref()
                                .map_or(SqlValue::Null, |k| SqlValue::Text(k.to_string())),
                            safe_err.map_or(SqlValue::Null, SqlValue::Text),
                            now.into(),
                            body.job_id.clone().into(),
                            (&shop_id).into(),
                        ],
                    )])
                    .await?;

                let row = res
                    .first()
                    .and_then(|r| r.rows.first())
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "heavy_job".to_string(),
                        id: body.job_id,
                    })?;

                Ok::<Value, EngineError>(json!({
                    "job_id": row.get("id").and_then(Value::as_str),
                    "shop_id": row.get("shop_id").and_then(Value::as_str),
                    "job_state": row.get("job_state").and_then(Value::as_str),
                    "r2_result_key": row.get("r2_result_key").cloned().unwrap_or(Value::Null),
                    "error_message": row.get("error_message").cloned().unwrap_or(Value::Null),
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

async fn ack_provider_webhook(
    state: AppState,
    raw: WebhookRawBytes,
    category: &'static str,
    provider: String,
) -> Response {
    let req_id = raw.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let now = env.now_ms();
                verify_signed_webhook_payload(
                    &raw.headers,
                    &raw.raw_body,
                    env.webhook_secret.expose_secret(),
                    now,
                )?;

                let payload: Value = serde_json::from_slice(&raw.raw_body).map_err(|e| {
                    EngineError::Validation {
                        code: "INVALID_WEBHOOK_JSON",
                        message: format!("Malformed {category} webhook JSON: {e}"),
                    }
                })?;

                let clean_provider: String = provider
                    .trim()
                    .to_ascii_lowercase()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .take(40)
                    .collect();
                if clean_provider.is_empty() {
                    return Err(EngineError::Validation {
                        code: "INVALID_PROVIDER",
                        message: "Webhook provider slug is invalid".to_string(),
                    });
                }

                let event_id = payload
                    .get("event_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty() && s.len() <= 80);

                let mut deduplicated = false;
                if let Some(ref eid) = event_id {
                    let lock_key = if category == "platform-billing" {
                        LinearizableKey::PlatformWebhookDedup {
                            provider: clean_provider.clone(),
                            event_id: eid.clone(),
                        }
                        .to_scoped_key()?
                    } else if let Some(shop_str) = payload.get("shop_id").and_then(Value::as_str) {
                        let shop_id = ShopId::parse(shop_str)?;
                        LinearizableKey::WebhookDedup {
                            shop_id,
                            provider: format!("{category}_{clean_provider}"),
                            event_id: eid.clone(),
                        }
                        .to_scoped_key()?
                    } else {
                        LinearizableKey::PlatformWebhookDedup {
                            provider: format!("{category}_{clean_provider}"),
                            event_id: eid.clone(),
                        }
                        .to_scoped_key()?
                    };

                    let acquired = env.locks().set_nx_once(&lock_key, 86_400).await?;
                    deduplicated = !acquired;
                }

                Ok::<Value, EngineError>(json!({
                    "acknowledged": true,
                    "category": category,
                    "provider": clean_provider,
                    "deduplicated": deduplicated,
                    "received_at_ms": now,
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

async fn payment_webhook_handler(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    raw: WebhookRawBytes,
) -> Response {
    ack_provider_webhook(state, raw, "payment", provider).await
}

async fn logistics_webhook_handler(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    raw: WebhookRawBytes,
) -> Response {
    ack_provider_webhook(state, raw, "logistics", provider).await
}

async fn mailbox_webhook_handler(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    raw: WebhookRawBytes,
) -> Response {
    ack_provider_webhook(state, raw, "mailbox", provider).await
}

async fn platform_billing_webhook_handler(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    raw: WebhookRawBytes,
) -> Response {
    ack_provider_webhook(state, raw, "platform-billing", provider).await
}
