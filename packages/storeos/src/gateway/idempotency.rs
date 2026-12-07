//! OwnPay-style HTTP `Idempotency-Key` SHA-256 guard (`orchestrator_idempotency`)
//! detecting payload mismatch (`400`), concurrent in-flight races (`409`), `2xx` replay, and failure unlock.

use crate::state::AppState;
use axum::http::StatusCode;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::pin::Pin;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, UlidId};

const IDEM_IN_PROGRESS: &str = "IN_PROGRESS";
const IDEM_COMPLETE: &str = "COMPLETE";
const DEFAULT_HTTP_IDEM_TTL_SECS: i64 = 86_400;

#[derive(Clone, Debug)]
pub struct IdemScope {
    pub shop_id: String,
    pub idem_key: String,
    pub method: String,
    pub path: String,
}

#[derive(Clone, Debug)]
pub struct IdemRequestMeta {
    pub method: String,
    pub path: String,
    pub query: String,
    pub body_bytes: Vec<u8>,
}

impl IdemRequestMeta {
    pub fn new(
        method: impl Into<String>,
        path: impl Into<String>,
        query: impl Into<String>,
        body_bytes: &[u8],
    ) -> Self {
        Self {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            body_bytes: body_bytes.to_vec(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum HttpIdemStart {
    Acquired { lock_token: String },
    Replay { status: StatusCode, body: Value },
}

pub fn compute_request_sha256(meta: &IdemRequestMeta) -> String {
    let mut hasher = Sha256::new();
    hasher.update(meta.method.trim().to_ascii_uppercase().as_bytes());
    hasher.update(b"\n");
    hasher.update(meta.path.trim().as_bytes());
    hasher.update(b"\n");
    hasher.update(meta.query.trim().as_bytes());
    hasher.update(b"\n");
    hasher.update(&meta.body_bytes);
    hex::encode(hasher.finalize())
}

pub fn validate_idem_key(raw_key: &str) -> Result<String, EngineError> {
    let trimmed = raw_key.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_IDEMPOTENCY_KEY",
            message: "Idempotency-Key must be 1..=128 URL-safe ASCII characters".to_string(),
        });
    }
    Ok(trimmed.to_string())
}

pub async fn begin_http_idempotency(
    store: &dyn SqlStore,
    scope: &IdemScope,
    request_sha256: &str,
    ttl_secs: i64,
    now_ms: i64,
) -> Result<HttpIdemStart, EngineError> {
    let clean_key = validate_idem_key(&scope.idem_key)?;
    let upper_method = scope.method.trim().to_ascii_uppercase();
    let expires_at_ms =
        now_ms.saturating_add(ttl_secs.clamp(5, DEFAULT_HTTP_IDEM_TTL_SECS) * 1_000);
    let id = UlidId::new().to_string();
    let lock_token = UlidId::new().to_string();

    store
        .exec_batch_atomic(vec![SqlStmt::new(
            "DELETE FROM orchestrator_idempotency \
             WHERE shop_id = ? AND idem_key = ? AND method = ? AND path = ? AND expires_at_ms <= ?",
            vec![
                scope.shop_id.as_str().into(),
                clean_key.clone().into(),
                upper_method.clone().into(),
                scope.path.as_str().into(),
                now_ms.into(),
            ],
        )])
        .await?;

    let insert = SqlStmt::new(
        "INSERT INTO orchestrator_idempotency (
            id, shop_id, idem_key, method, path, request_sha256, state,
            response_status, response_body_json, lock_token, expires_at_ms, created_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?, ?)",
        vec![
            id.into(),
            scope.shop_id.as_str().into(),
            clean_key.clone().into(),
            upper_method.clone().into(),
            scope.path.as_str().into(),
            request_sha256.into(),
            IDEM_IN_PROGRESS.into(),
            lock_token.clone().into(),
            expires_at_ms.into(),
            now_ms.into(),
        ],
    );

    match store.exec_batch_atomic(vec![insert]).await {
        Ok(_) => Ok(HttpIdemStart::Acquired { lock_token }),
        Err(EngineError::Conflict { .. }) => {
            let existing = store
                .query_one_opt(
                    "SELECT request_sha256, state, response_status, response_body_json \
                     FROM orchestrator_idempotency \
                     WHERE shop_id = ? AND idem_key = ? AND method = ? AND path = ?",
                    vec![
                        scope.shop_id.as_str().into(),
                        clean_key.into(),
                        upper_method.into(),
                        scope.path.as_str().into(),
                    ],
                )
                .await?
                .ok_or_else(|| EngineError::Validation {
                    code: "IDEMPOTENCY_IN_FLIGHT",
                    message: "Concurrent identical request already running".to_string(),
                })?;

            let stored_hash = existing
                .get("request_sha256")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !constant_time_eq::constant_time_eq(
                stored_hash.as_bytes(),
                request_sha256.as_bytes(),
            ) {
                return Err(EngineError::Validation {
                    code: "IDEMPOTENCY_PAYLOAD_MISMATCH",
                    message: "Idempotency-Key reused with a different request payload".to_string(),
                });
            }

            let state = existing
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or(IDEM_IN_PROGRESS);
            if state == IDEM_COMPLETE {
                let code_num = existing
                    .get("response_status")
                    .and_then(Value::as_i64)
                    .and_then(|v| u16::try_from(v).ok())
                    .unwrap_or(200);
                let status = StatusCode::from_u16(code_num).unwrap_or(StatusCode::OK);
                let body_str = existing
                    .get("response_body_json")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let body_val: Value = serde_json::from_str(body_str)
                    .unwrap_or_else(|_| Value::Object(Default::default()));
                return Ok(HttpIdemStart::Replay {
                    status,
                    body: body_val,
                });
            }

            Err(EngineError::Validation {
                code: "IDEMPOTENCY_IN_FLIGHT",
                message: "Request with this Idempotency-Key is currently in progress".to_string(),
            })
        }
        Err(other) => Err(other),
    }
}

pub async fn complete_http_idempotency(
    store: &dyn SqlStore,
    scope: &IdemScope,
    lock_token: &str,
    status: StatusCode,
    body: &Value,
) -> Result<(), EngineError> {
    let json_text =
        serde_json::to_string(body).map_err(|e| EngineError::Permanent(e.to_string()))?;
    store
        .exec_batch_atomic(vec![SqlStmt::new(
            "UPDATE orchestrator_idempotency \
             SET state = ?, response_status = ?, response_body_json = ? \
             WHERE shop_id = ? AND idem_key = ? AND method = ? AND path = ? AND lock_token = ?",
            vec![
                IDEM_COMPLETE.into(),
                i64::from(status.as_u16()).into(),
                SqlValue::Text(json_text),
                scope.shop_id.as_str().into(),
                scope.idem_key.trim().into(),
                scope.method.trim().to_ascii_uppercase().into(),
                scope.path.as_str().into(),
                lock_token.into(),
            ],
        )])
        .await
        .map(|_| ())
}

pub async fn abort_http_idempotency(
    store: &dyn SqlStore,
    scope: &IdemScope,
    lock_token: &str,
) -> Result<(), EngineError> {
    store
        .exec_batch_atomic(vec![SqlStmt::new(
            "DELETE FROM orchestrator_idempotency \
             WHERE shop_id = ? AND idem_key = ? AND method = ? AND path = ? AND lock_token = ?",
            vec![
                scope.shop_id.as_str().into(),
                scope.idem_key.trim().into(),
                scope.method.trim().to_ascii_uppercase().into(),
                scope.path.as_str().into(),
                lock_token.into(),
            ],
        )])
        .await
        .map(|_| ())
}

pub async fn execute_with_idempotency<F>(
    state: &AppState,
    shop_id: &str,
    idem_key_opt: Option<&str>,
    meta: &IdemRequestMeta,
    handler: F,
) -> Result<(StatusCode, Value, bool), EngineError>
where
    F: FnOnce() -> Pin<Box<dyn Future<Output = Result<(StatusCode, Value), EngineError>> + Send>>
        + Send
        + 'static,
{
    let Some(raw_key) = idem_key_opt.map(str::trim).filter(|s| !s.is_empty()) else {
        let (st, val) = handler().await?;
        return Ok((st, val, false));
    };

    let req_hash = compute_request_sha256(meta);
    let scope = IdemScope {
        shop_id: shop_id.to_string(),
        idem_key: raw_key.to_string(),
        method: meta.method.clone(),
        path: meta.path.clone(),
    };
    let s1 = scope.clone();
    let h1 = req_hash.clone();
    let start = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let now = env.now_ms();
                begin_http_idempotency(env.store(), &s1, &h1, 86_400, now).await
            })
        })
        .await??;

    let lock_token = match start {
        HttpIdemStart::Replay { status, body } => return Ok((status, body, true)),
        HttpIdemStart::Acquired { lock_token } => lock_token,
    };

    match handler().await {
        Ok((status, body)) if status.is_success() => {
            let b_clone = body.clone();
            let sc = scope.clone();
            state
                .try_run_local(move |env| {
                    Box::pin(async move {
                        complete_http_idempotency(env.store(), &sc, &lock_token, status, &b_clone)
                            .await
                    })
                })
                .await??;
            Ok((status, body, false))
        }
        Ok((status, body)) => {
            let sc = scope.clone();
            state
                .try_run_local(move |env| {
                    Box::pin(async move { abort_http_idempotency(env.store(), &sc, &lock_token).await })
                })
                .await??;
            Ok((status, body, false))
        }
        Err(err) => {
            let sc = scope.clone();
            let _ = state
                .try_run_local(move |env| {
                    Box::pin(async move { abort_http_idempotency(env.store(), &sc, &lock_token).await })
                })
                .await;
            Err(err)
        }
    }
}
