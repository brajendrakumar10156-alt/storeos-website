//! Kong/APISIX ControlFlow Outer Gateway (`GatewayService`), CORS Policy,
//! CSRF Verification Helper, Security Response Headers & Audit Log Guarantee.

use crate::gateway::envelope::ApiError;
use crate::gateway::pre_ingress::{
    inspect_and_buffer_request, DEFAULT_ADMIN_WEBHOOK_BODY_LIMIT_BYTES,
    DEFAULT_PUBLIC_BODY_LIMIT_BYTES,
};
use crate::state::AppState;
use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, Uri};
use axum::response::Response;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use storeos_kernel::gateway::csrf_cors::{
    verify_sec_fetch_site, CorsResponsePolicy, CsrfDoubleSubmitGuard,
};
use storeos_kernel::gateway::envelope::strip_sensitive_query_params;
use storeos_kernel::gateway::throttle::{RateLimitDecision, RateLimitScopeKey};
use storeos_kernel::gateway::trusted_proxy::TrustedProxyPolicy;
use storeos_kernel::types::{EngineError, SecretString};
use tower_service::Service;

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    pub public_body_limit_bytes: usize,
    pub admin_webhook_body_limit_bytes: usize,
    pub rate_limit_capacity: u32,
    pub rate_limit_leak_per_sec: u32,
    pub trusted_proxy_policy: TrustedProxyPolicy,
    pub cors_allowed_origins: Vec<String>,
    pub allow_dev_localhost: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            public_body_limit_bytes: DEFAULT_PUBLIC_BODY_LIMIT_BYTES,
            admin_webhook_body_limit_bytes: DEFAULT_ADMIN_WEBHOOK_BODY_LIMIT_BYTES,
            rate_limit_capacity: 120,
            rate_limit_leak_per_sec: 20,
            trusted_proxy_policy: TrustedProxyPolicy::cloudflare_edge(),
            cors_allowed_origins: vec!["https://shop.storeos.in".to_string()],
            allow_dev_localhost: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EdgeRequestContext {
    pub request_id: String,
    pub canonical_path: String,
    pub sanitized_query: String,
    pub client_ip: String,
    pub hostname: String,
    pub body_bytes: Bytes,
    pub now_ms: i64,
}

#[derive(Clone, Debug)]
pub struct AuditLogRecord {
    pub request_id: String,
    pub method: String,
    pub path: String,
    pub sanitized_query: String,
    pub status: u16,
    pub client_ip: String,
    pub host: String,
}

#[derive(Clone)]
pub struct GatewayService<S> {
    inner: S,
    state: AppState,
    cfg: GatewayConfig,
}

impl<S> GatewayService<S> {
    pub fn new(inner: S, state: AppState, cfg: GatewayConfig) -> Self {
        state.configure_rate_limiter(cfg.rate_limit_capacity, cfg.rate_limit_leak_per_sec);
        Self { inner, state, cfg }
    }
}

impl<S> Service<Request<Body>> for GatewayService<S>
where
    S: Service<Request<Body>, Response = Response<Body>, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<Body>) -> Self::Future {
        let mut inner = self.inner.clone();
        let state = self.state.clone();
        let cfg = self.cfg.clone();

        Box::pin(async move {
            let now_ms = state.now_ms();
            let (mut parts, body) = req.into_parts();
            let raw_origin = parts
                .headers
                .get(header::ORIGIN)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let raw_method = parts.method.as_str().to_string();
            let raw_path = parts.uri.path().to_string();

            let request_id: String;
            let mut client_ip = "127.0.0.1".to_string();
            let mut host = "unknown".to_string();
            let mut canonical_path = raw_path.clone();
            let mut sanitized_query = String::new();
            let mut rate_decision: Option<RateLimitDecision> = None;

            let pre_res = inspect_and_buffer_request(
                &parts,
                body,
                &cfg.trusted_proxy_policy,
                cfg.public_body_limit_bytes,
                cfg.admin_webhook_body_limit_bytes,
                now_ms,
            )
            .await;

            let mut resp = match pre_res {
                Err((err_req_id, err)) => {
                    request_id = err_req_id;
                    ApiError::from(err).into_response_with_id(&request_id)
                }
                Ok(pre) => {
                    request_id = pre.request_id.clone();
                    client_ip = pre.client_ip.clone();
                    host = pre.resolved_host.hostname.clone();
                    canonical_path = pre.canonical_uri.canonical_path().to_string();
                    sanitized_query = pre
                        .canonical_uri
                        .query()
                        .map(strip_sensitive_query_params)
                        .unwrap_or_default();

                    if parts.method == Method::OPTIONS {
                        let mut empty_resp = Response::new(Body::empty());
                        *empty_resp.status_mut() = StatusCode::NO_CONTENT;
                        empty_resp
                    } else {
                        let bucket_key = RateLimitScopeKey::per_host_ip(&host, &client_ip);
                        let now_u64 = u64::try_from(now_ms.max(0)).unwrap_or(0);
                        let rl = state.check_rate_limit(&bucket_key, 1, now_u64);
                        rate_decision = Some(rl);

                        if !rl.allowed {
                            ApiError::from(EngineError::RateLimited {
                                retry_after_secs: rl.reset_after_secs,
                            })
                            .into_response_with_id(&request_id)
                        } else {
                            let new_pq = if let Some(q) = pre.canonical_uri.query() {
                                format!("{}?{q}", pre.canonical_uri.canonical_path())
                            } else {
                                pre.canonical_uri.canonical_path().to_string()
                            };
                            if let Ok(clean_uri) = new_pq.parse::<Uri>() {
                                parts.uri = clean_uri;
                            }
                            parts.extensions.insert(EdgeRequestContext {
                                request_id: request_id.clone(),
                                canonical_path: canonical_path.clone(),
                                sanitized_query: sanitized_query.clone(),
                                client_ip: client_ip.clone(),
                                hostname: host.clone(),
                                body_bytes: pre.body_bytes.clone(),
                                now_ms,
                            });
                            let rebuilt = Request::from_parts(parts, Body::from(pre.body_bytes));
                            match inner.call(rebuilt).await {
                                Ok(r) => r,
                                Err(never) => match never {},
                            }
                        }
                    }
                }
            };

            // Guaranteed ControlFlow Finalizer: security headers + CORS + RateLimit + Audit Log
            let cors_policy = CorsResponsePolicy::from_verified_domains(
                &[],
                &cfg.cors_allowed_origins,
                cfg.allow_dev_localhost,
                false,
                600,
            )
            .ok();
            finalize_response_headers(
                resp.headers_mut(),
                &request_id,
                cors_policy.as_ref(),
                raw_origin.as_deref(),
                rate_decision,
            );
            state.record_audit_log(AuditLogRecord {
                request_id,
                method: raw_method,
                path: canonical_path,
                sanitized_query,
                status: resp.status().as_u16(),
                client_ip,
                host,
            });
            Ok(resp)
        })
    }
}

fn finalize_response_headers(
    hdrs: &mut HeaderMap,
    request_id: &str,
    cors_policy: Option<&CorsResponsePolicy>,
    request_origin: Option<&str>,
    rate_decision: Option<RateLimitDecision>,
) {
    if let Ok(val) = HeaderValue::from_str(request_id) {
        hdrs.insert(HeaderName::from_static("x-request-id"), val);
    }
    hdrs.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    hdrs.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    hdrs.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    if !hdrs.contains_key(header::CACHE_CONTROL) {
        hdrs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }

    if let Some(policy) = cors_policy {
        for (name, value) in policy.response_headers(request_origin) {
            let lower = name.to_ascii_lowercase();
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(lower.as_bytes()),
                HeaderValue::from_str(&value),
            ) {
                hdrs.insert(hn, hv);
            }
        }
    } else {
        hdrs.insert(header::VARY, HeaderValue::from_static("Origin"));
    }

    if let Some(rl) = rate_decision {
        if let Ok(v) = HeaderValue::from_str(&rl.limit.to_string()) {
            hdrs.insert(HeaderName::from_static("ratelimit-limit"), v);
        }
        if let Ok(v) = HeaderValue::from_str(&rl.remaining.to_string()) {
            hdrs.insert(HeaderName::from_static("ratelimit-remaining"), v);
        }
        if let Ok(v) = HeaderValue::from_str(&rl.reset_after_secs.to_string()) {
            hdrs.insert(HeaderName::from_static("ratelimit-reset"), v);
        }
        if !rl.allowed
            && let Ok(v) = HeaderValue::from_str(&rl.reset_after_secs.max(1).to_string())
        {
            hdrs.insert(HeaderName::from_static("retry-after"), v);
        }
    }
}

/// Verifies `Sec-Fetch-Site` + HMAC CSRF double-submit token for browser-cookie authenticated writes.
pub fn enforce_cookie_csrf_guard(
    method: &str,
    headers: &HeaderMap,
    host: &str,
    signing_secret: &SecretString,
    session_binding: &str,
    now_ms: i64,
) -> Result<(), EngineError> {
    let sec_fetch = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok());
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    verify_sec_fetch_site(method, sec_fetch, origin, host)?;

    let csrf_header = headers.get("x-csrf-token").and_then(|v| v.to_str().ok());
    let csrf_cookie = extract_cookie_value(headers, "storeos_csrf");
    let now_secs = u64::try_from(now_ms.div_euclid(1_000).max(0)).unwrap_or(0);
    CsrfDoubleSubmitGuard::new(3_600).verify_request(
        method,
        signing_secret,
        session_binding,
        csrf_cookie.as_deref(),
        csrf_header,
        now_secs,
    )
}

pub fn extract_cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for pair in raw.split(';') {
        let trimmed = pair.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == name
        {
            return Some(v.trim().to_string());
        }
    }
    None
}
