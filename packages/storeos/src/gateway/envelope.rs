//! Canonical API response envelopes, safe error mapping (opaque `500`, anti-IDOR `404`),
//! opaque base64 keyset cursor pagination, and RBAC `DisallowedFieldFilter` redaction.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use axum::body::Body;
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storeos_kernel::rbac::{strip_restricted_fields, FieldFilterPolicy};
use storeos_kernel::types::{EngineError, RequestContext};

#[derive(Clone, Debug, Serialize)]
pub struct ApiResponse<T: Serialize> {
    pub data: T,
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_more: bool,
}

impl<T: Serialize> ApiResponse<T> {
    pub fn ok(request_id: impl Into<String>, data: T) -> Response<Body> {
        Self::with_status(StatusCode::OK, request_id, data, None, false, false)
    }

    pub fn created(request_id: impl Into<String>, data: T) -> Response<Body> {
        Self::with_status(StatusCode::CREATED, request_id, data, None, false, false)
    }

    pub fn paged(
        request_id: impl Into<String>,
        data: T,
        cursor: Option<String>,
        has_more: bool,
    ) -> Response<Body> {
        Self::with_status(StatusCode::OK, request_id, data, cursor, has_more, false)
    }

    pub fn with_replay_status(
        request_id: impl Into<String>,
        status: StatusCode,
        data: T,
        replayed: bool,
    ) -> Response<Body> {
        Self::with_status(status, request_id, data, None, false, replayed)
    }

    pub fn with_status(
        status: StatusCode,
        request_id: impl Into<String>,
        data: T,
        cursor: Option<String>,
        has_more: bool,
        replayed: bool,
    ) -> Response<Body> {
        let req_id = request_id.into();
        let envelope = Self {
            data,
            request_id: req_id.clone(),
            cursor,
            has_more,
        };
        let bytes = serde_json::to_vec(&envelope).unwrap_or_else(|_| {
            b"{\"error\":{\"code\":\"SERIALIZATION_FAILED\",\"message\":\"Response encoding failed\"}}".to_vec()
        });
        let mut resp = Response::new(Body::from(bytes));
        *resp.status_mut() = status;
        let hdrs = resp.headers_mut();
        hdrs.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        if let Ok(val) = HeaderValue::from_str(&req_id) {
            hdrs.insert(HeaderName::from_static("x-request-id"), val);
        }
        if replayed {
            hdrs.insert(
                HeaderName::from_static("idempotency-replayed"),
                HeaderValue::from_static("true"),
            );
        }
        resp
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ApiErrorDetail {
    pub code: &'static str,
    pub message: String,
    pub request_id: String,
}

#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub public_message: String,
    pub retry_after_secs: Option<u64>,
    pub internal_redacted: bool,
}

impl ApiError {
    pub fn custom(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            public_message: message.into(),
            retry_after_secs: None,
            internal_redacted: false,
        }
    }

    pub fn into_response_with_id(self, request_id: impl Into<String>) -> Response<Body> {
        let req_id = request_id.into();
        let body = json!({
            "error": ApiErrorDetail {
                code: self.code,
                message: self.public_message,
                request_id: req_id.clone(),
            }
        });
        let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| {
            b"{\"error\":{\"code\":\"INTERNAL_ERROR\",\"message\":\"An unexpected internal error occurred\"}}".to_vec()
        });
        let mut resp = Response::new(Body::from(bytes));
        *resp.status_mut() = self.status;
        let hdrs = resp.headers_mut();
        hdrs.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        hdrs.insert(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        hdrs.insert(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        );
        if let Ok(val) = HeaderValue::from_str(&req_id) {
            hdrs.insert(HeaderName::from_static("x-request-id"), val);
        }
        if let Some(secs) = self.retry_after_secs
            && let Ok(val) = HeaderValue::from_str(&secs.max(1).to_string())
        {
            hdrs.insert(HeaderName::from_static("retry-after"), val);
        }
        resp
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response<Body> {
        self.into_response_with_id("unassigned")
    }
}

impl From<EngineError> for ApiError {
    fn from(err: EngineError) -> Self {
        match err {
            EngineError::Validation { code, message } => {
                let status = match code {
                    "PAYLOAD_TOO_LARGE" => StatusCode::PAYLOAD_TOO_LARGE,
                    "EXPECTATION_FAILED" => StatusCode::EXPECTATION_FAILED,
                    "IDEMPOTENCY_IN_FLIGHT" => StatusCode::CONFLICT,
                    _ => StatusCode::BAD_REQUEST,
                };
                Self::custom(status, code, message)
            }
            EngineError::Unauthorized(msg) => Self::custom(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", msg),
            EngineError::Forbidden { resource, operation } => Self::custom(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                format!("Access denied for {resource}:{operation}"),
            ),
            EngineError::NotFound { entity, id } => Self::custom(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                format!("{entity} '{id}' not found"),
            ),
            EngineError::Conflict { message } => Self::custom(StatusCode::CONFLICT, "CONFLICT", message),
            EngineError::PriceTampered { .. } => Self::custom(
                StatusCode::CONFLICT,
                "PRICE_TAMPERED",
                "Submitted amount does not match authoritative pricing",
            ),
            EngineError::CurrencyMismatch { expected, got } => Self::custom(
                StatusCode::UNPROCESSABLE_ENTITY,
                "CURRENCY_MISMATCH",
                format!("Currency mismatch: expected '{expected}', got '{got}'"),
            ),
            EngineError::InvalidStateTransition { entity, from, to } => Self::custom(
                StatusCode::CONFLICT,
                "INVALID_STATE_TRANSITION",
                format!("Cannot transition {entity} from '{from}' to '{to}'"),
            ),
            EngineError::SubscriptionHalted => Self::custom(
                StatusCode::PAYMENT_REQUIRED,
                "SUBSCRIPTION_HALTED",
                "Store subscription is halted; complete billing payment to re-enable mutations",
            ),
            EngineError::RateLimited { retry_after_secs } => Self {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "RATE_LIMITED",
                public_message: "Too many requests; retry later".to_string(),
                retry_after_secs: Some(retry_after_secs),
                internal_redacted: false,
            },
            EngineError::CircuitOpen {
                dependency,
                retry_after_secs,
            } => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "SERVICE_UNAVAILABLE",
                public_message: format!("Upstream dependency '{dependency}' temporarily unavailable"),
                retry_after_secs: Some(retry_after_secs),
                internal_redacted: false,
            },
            // Opaque 500: NEVER expose internal SQL errors, secret hashes, or stack diagnostics.
            EngineError::Permanent(_)
            | EngineError::Transient(_)
            | EngineError::MathOverflow
            | EngineError::QueueWait { .. }
            | EngineError::SkipExecution(_) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "INTERNAL_ERROR",
                public_message: "An unexpected internal error occurred".to_string(),
                retry_after_secs: None,
                internal_redacted: true,
            },
        }
    }
}

/// Masks cross-tenant `Forbidden` errors into `404 NotFound` so resource IDs cannot be enumerated (anti-IDOR).
pub fn mask_cross_tenant_error(err: EngineError, entity: &str, id: &str) -> EngineError {
    match err {
        EngineError::Forbidden { .. } => EngineError::NotFound {
            entity: entity.to_string(),
            id: id.to_string(),
        },
        other => other,
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CursorPageParams {
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

impl CursorPageParams {
    pub fn clamped_limit(&self) -> u32 {
        self.limit.unwrap_or(20).clamp(1, 100)
    }

    pub fn encode_cursor(ts_ms: i64, id: &str) -> String {
        URL_SAFE_NO_PAD.encode(format!("{ts_ms}|{id}").as_bytes())
    }

    pub fn decode_cursor(raw: &str) -> Result<(i64, String), EngineError> {
        let trimmed = raw.trim();
        let bytes = URL_SAFE_NO_PAD.decode(trimmed).map_err(|_| EngineError::Validation {
            code: "INVALID_CURSOR",
            message: "Malformed pagination cursor".to_string(),
        })?;
        let text = String::from_utf8(bytes).map_err(|_| EngineError::Validation {
            code: "INVALID_CURSOR",
            message: "Malformed UTF-8 pagination cursor".to_string(),
        })?;
        let (ts_raw, id) = text.split_once('|').ok_or_else(|| EngineError::Validation {
            code: "INVALID_CURSOR",
            message: "Missing pagination cursor separator".to_string(),
        })?;
        let ts = ts_raw.parse::<i64>().map_err(|_| EngineError::Validation {
            code: "INVALID_CURSOR",
            message: "Invalid pagination timestamp".to_string(),
        })?;
        if id.trim().is_empty() || id.len() > 128 {
            return Err(EngineError::Validation {
                code: "INVALID_CURSOR",
                message: "Invalid pagination cursor identifier".to_string(),
            });
        }
        Ok((ts, id.to_string()))
    }
}

/// Applies kernel `strip_restricted_fields` RBAC filter + optional endpoint-specific `disallowed_fields`.
pub fn to_filtered_api_value<T: Serialize>(
    ctx: &RequestContext,
    value: &T,
    disallowed_fields: &[&str],
) -> Result<Value, EngineError> {
    let mut json = serde_json::to_value(value).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let disallowed: Vec<String> = disallowed_fields.iter().map(|s| (*s).to_string()).collect();
    strip_restricted_fields(&ctx.actor, &FieldFilterPolicy::default(), &disallowed, &mut json);
    Ok(json)
}
