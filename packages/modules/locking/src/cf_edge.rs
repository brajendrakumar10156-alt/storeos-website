//! Cloudflare Workers `wasm32` bindings for `EdgeHttpTransport` (`AbortController` timeout +
//! `RequestRedirect::Error`), `KvStore`, `Cache::default()`, and native `RateLimiter`.
//!
//! Security invariant: `CloudflareKvEdgeCache` and `CloudflareEdgeCacheApi` implement ONLY
//! `EdgeCache` (never `LinearizableLock` or `IdempotencyStore`), blocking eventual-KV race leaks.

use crate::config::{
    EdgeClock, CLOUDFLARE_KV_MIN_TTL_SECS, DEFAULT_COMMAND_TIMEOUT_MS, MAX_COMMAND_TIMEOUT_MS,
    MIN_COMMAND_TIMEOUT_MS,
};
use crate::transport::{
    EdgeHttpBinaryRequest, EdgeHttpBinaryResponse, EdgeHttpRequest, EdgeHttpResponse,
    EdgeHttpTransport,
};
use futures::future::{select, Either};
use futures::pin_mut;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use storeos_kernel::locking::{ensure_valid_ttl, EdgeCache, RateLimitOutcome, RateLimiter};
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{BoxLocal, EdgeCacheKey, EngineError, ScopedKey};
use wasm_bindgen::JsValue;
use worker::kv::KvStore;
use worker::{
    AbortController, Cache, Delay, Fetch, Headers, Method, RateLimiter as CfRateLimiter,
    Request, RequestInit, RequestRedirect, Response,
};

const MAX_TEXT_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_BINARY_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Wall-clock seconds backed by V8 `js_sys::Date::now()` inside Cloudflare Workers isolates.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkerDateClock;

impl EdgeClock for WorkerDateClock {
    fn now_secs(&self) -> u64 {
        let millis = js_sys::Date::now();
        if !millis.is_finite() || millis <= 0.0 {
            return 0;
        }
        (millis / 1_000.0) as u64
    }
}

/// Hardened Cloudflare Workers `Fetch` transport with `AbortController` timeout, `Redirect::Error`,
/// and strict 2 MiB / 32 MiB streaming memory guards.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkerFetchTransport;

impl EdgeHttpTransport for WorkerFetchTransport {
    fn send<'a>(&'a self, req: EdgeHttpRequest) -> BoxLocal<'a, EdgeHttpResponse> {
        Box::pin(async move {
            let bytes = send_and_read_bounded(
                &req.method,
                &req.url,
                &req.headers,
                Some(JsValue::from_str(&req.body)),
                !req.body.is_empty(),
                req.timeout_ms,
                MAX_TEXT_RESPONSE_BYTES,
                req.follow_redirects,
            )
            .await?;
            let (status, raw) = bytes;
            let body = String::from_utf8(raw)
                .map_err(|e| EngineError::Transient(format!("Invalid UTF-8 fetch body: {e}")))?;
            Ok(EdgeHttpResponse { status, body })
        })
    }

    fn send_bytes<'a>(&'a self, req: EdgeHttpBinaryRequest) -> BoxLocal<'a, EdgeHttpBinaryResponse> {
        Box::pin(async move {
            let has_body = !req.body.is_empty();
            let js_body = if has_body {
                Some(js_sys::Uint8Array::from(req.body.as_slice()).into())
            } else {
                None
            };
            let (status, body) = send_and_read_bounded(
                &req.method,
                &req.url,
                &req.headers,
                js_body,
                has_body,
                req.timeout_ms,
                MAX_BINARY_RESPONSE_BYTES,
                false,
            )
            .await?;
            Ok(EdgeHttpBinaryResponse { status, body })
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_and_read_bounded(
    method_str: &str,
    url: &str,
    req_headers: &[(String, String)],
    body: Option<JsValue>,
    has_body: bool,
    timeout_ms: u32,
    max_bytes: usize,
    manual_redirect_surface: bool,
) -> Result<(u16, Vec<u8>), EngineError> {
    let safe_url = validate_public_https_url(url)?;
    let headers = Headers::new();
    for (k, v) in req_headers {
        headers
            .set(k, v)
            .map_err(|e| EngineError::Transient(format!("Invalid HTTP header '{k}': {e:?}")))?;
    }

    let method_upper = method_str.trim().to_ascii_uppercase();
    let method = match method_upper.as_str() {
        "GET" => Method::Get,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        _ => Method::Post,
    };

    let mut init = RequestInit::new();
    let redirect_mode = if manual_redirect_surface {
        RequestRedirect::Manual
    } else {
        RequestRedirect::Error
    };
    init.with_method(method)
        .with_headers(headers)
        .with_redirect(redirect_mode);

    if has_body && !matches!(method_upper.as_str(), "GET" | "HEAD") {
        init.with_body(body);
    }

    let worker_req = Request::new_with_init(&safe_url, &init)
        .map_err(|e| EngineError::Transient(format!("Fetch Request build failed: {e:?}")))?;

    let effective_timeout_ms = if timeout_ms == 0 {
        DEFAULT_COMMAND_TIMEOUT_MS
    } else {
        timeout_ms.clamp(MIN_COMMAND_TIMEOUT_MS, MAX_COMMAND_TIMEOUT_MS)
    };

    let controller = AbortController::default();
    let signal = controller.signal();
    let work_fut = async {
        let mut resp = Fetch::Request(worker_req)
            .send_with_signal(&signal)
            .await
            .map_err(|e| EngineError::Transient(format!("Edge fetch failed: {e:?}")))?;
        let status = resp.status_code();
        let raw = read_bounded_stream(&mut resp, max_bytes).await?;
        Ok::<(u16, Vec<u8>), EngineError>((status, raw))
    };
    let timeout_fut = Delay::from(Duration::from_millis(u64::from(effective_timeout_ms)));
    pin_mut!(work_fut, timeout_fut);

    match select(work_fut, timeout_fut).await {
        Either::Left((res, _)) => res,
        Either::Right(((), _)) => {
            controller.abort();
            Err(EngineError::Transient(format!(
                "Edge HTTP request timed out after {effective_timeout_ms}ms"
            )))
        }
    }
}

async fn read_bounded_stream(resp: &mut Response, max_bytes: usize) -> Result<Vec<u8>, EngineError> {
    if let Ok(Some(cl)) = resp.headers().get("content-length")
        && let Ok(declared) = cl.trim().parse::<usize>()
        && declared > max_bytes
    {
        return Err(EngineError::Transient(format!(
            "HTTP response size {declared} exceeds {max_bytes} byte isolate cap"
        )));
    }
    let mut out = Vec::new();
    let mut stream = resp
        .stream()
        .map_err(|e| EngineError::Transient(format!("Fetch response stream error: {e:?}")))?;
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res
            .map_err(|e| EngineError::Transient(format!("Fetch stream chunk error: {e:?}")))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(EngineError::Transient(format!(
                "HTTP response body exceeded {max_bytes} byte memory cap"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct KvTimedValue {
    expires_at_secs: u64,
    value: String,
}

/// Eventual-consistency Cloudflare `KvStore` cache adapter strictly scoped to `EdgeCacheKey`.
pub struct CloudflareKvEdgeCache {
    kv: KvStore,
    clock: WorkerDateClock,
}

impl CloudflareKvEdgeCache {
    pub fn from_env(env: &worker::Env, binding: &str) -> Result<Self, EngineError> {
        let kv = env
            .kv(binding)
            .map_err(|_| EngineError::Transient("Cloudflare KV binding unavailable".to_string()))?;
        Ok(Self {
            kv,
            clock: WorkerDateClock,
        })
    }
}

impl EdgeCache for CloudflareKvEdgeCache {
    fn get_cached_text<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, Option<String>> {
        Box::pin(async move {
            let raw = self
                .kv
                .get(key.as_url_str())
                .text()
                .await
                .map_err(|_| EngineError::Transient("Cloudflare KV read error".to_string()))?;
            let Some(payload) = raw else {
                return Ok(None);
            };
            let Ok(rec) = serde_json::from_str::<KvTimedValue>(&payload) else {
                return Ok(None);
            };
            if rec.expires_at_secs <= self.clock.now_secs() {
                return Ok(None);
            }
            Ok(Some(rec.value))
        })
    }

    fn put_cached_text<'a>(
        &'a self,
        key: &'a EdgeCacheKey,
        value: &'a str,
        ttl_secs: u64,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?;
            let cf_ttl = valid_ttl.max(CLOUDFLARE_KV_MIN_TTL_SECS);
            let rec = KvTimedValue {
                expires_at_secs: self.clock.now_secs().saturating_add(valid_ttl),
                value: value.to_string(),
            };
            let encoded = serde_json::to_string(&rec)
                .map_err(|e| EngineError::Permanent(format!("KV encode failed: {e}")))?;
            self.kv
                .put(key.as_url_str(), encoded)
                .map_err(|_| EngineError::Transient("Cloudflare KV prepare failed".to_string()))?
                .expiration_ttl(cf_ttl)
                .execute()
                .await
                .map_err(|_| EngineError::Transient("Cloudflare KV write failed".to_string()))
        })
    }

    fn delete_cached_key<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.kv
                .delete(key.as_url_str())
                .await
                .map_err(|_| EngineError::Transient("Cloudflare KV delete failed".to_string()))
        })
    }
}

/// Cloudflare PoP Cache API (`worker::Cache::default()`) adapter keyed by `EdgeCacheKey`.
#[derive(Default)]
pub struct CloudflareEdgeCacheApi {
    cache: Cache,
}

impl CloudflareEdgeCacheApi {
    pub fn new() -> Self {
        Self::default()
    }
}

impl EdgeCache for CloudflareEdgeCacheApi {
    fn get_cached_text<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, Option<String>> {
        Box::pin(async move {
            let hit = self
                .cache
                .get(key.as_url_str(), false)
                .await
                .map_err(|_| EngineError::Transient("Cloudflare Cache get failed".to_string()))?;
            let Some(mut resp) = hit else {
                return Ok(None);
            };
            let text = resp
                .text()
                .await
                .map_err(|_| EngineError::Transient("Cloudflare Cache body read failed".to_string()))?;
            Ok(Some(text))
        })
    }

    fn put_cached_text<'a>(
        &'a self,
        key: &'a EdgeCacheKey,
        value: &'a str,
        ttl_secs: u64,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?;
            let headers = Headers::new();
            headers
                .set("cache-control", &format!("public, max-age={valid_ttl}"))
                .map_err(|_| EngineError::Transient("Cache-Control header error".to_string()))?;
            headers
                .set("content-type", "application/json; charset=utf-8")
                .map_err(|_| EngineError::Transient("Content-Type header error".to_string()))?;
            let resp = Response::ok(value.to_string())
                .map_err(|_| EngineError::Transient("Cache Response build error".to_string()))?
                .with_headers(headers);
            self.cache
                .put(key.as_url_str(), resp)
                .await
                .map_err(|_| EngineError::Transient("Cloudflare Cache put failed".to_string()))
        })
    }

    fn delete_cached_key<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let _ = self
                .cache
                .delete(key.as_url_str(), false)
                .await
                .map_err(|_| EngineError::Transient("Cloudflare Cache delete failed".to_string()))?;
            Ok(())
        })
    }
}

/// Cloudflare native Workers Rate Limiting binding (`[[unsafe.bindings]] type = "ratelimit"`).
pub struct CloudflareRateLimitBinding {
    limiter: CfRateLimiter,
    fail_open_on_transient: bool,
}

impl CloudflareRateLimitBinding {
    pub fn from_env(env: &worker::Env, binding: &str) -> Result<Self, EngineError> {
        let limiter: CfRateLimiter = env.get_binding(binding).map_err(|_| {
            EngineError::Transient("Cloudflare RateLimiter binding unavailable".to_string())
        })?;
        Ok(Self {
            limiter,
            fail_open_on_transient: false,
        })
    }

    #[must_use]
    pub fn with_fail_open(mut self, allow_fail_open: bool) -> Self {
        self.fail_open_on_transient = allow_fail_open;
        self
    }
}

impl RateLimiter for CloudflareRateLimitBinding {
    fn check_and_consume_rate_limit<'a>(
        &'a self,
        key: &'a ScopedKey,
        _max_requests: u32,
        _window_secs: u64,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            match self.limiter.limit(key.as_str().to_string()).await {
                Ok(outcome) => Ok(outcome.success),
                Err(_) if self.fail_open_on_transient => Ok(true),
                Err(_) => Err(EngineError::Transient(
                    "Cloudflare RateLimiter RPC failed".to_string(),
                )),
            }
        })
    }

    fn check_rate_limit_outcome<'a>(
        &'a self,
        key: &'a ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'a, RateLimitOutcome> {
        Box::pin(async move {
            match self.limiter.limit(key.as_str().to_string()).await {
                Ok(outcome) => Ok(RateLimitOutcome::new(
                    outcome.success,
                    if outcome.success {
                        max_requests.saturating_sub(1)
                    } else {
                        0
                    },
                    window_secs,
                    false,
                )),
                Err(_) if self.fail_open_on_transient => Ok(RateLimitOutcome::new(
                    true,
                    max_requests.saturating_sub(1),
                    window_secs,
                    true,
                )),
                Err(_) => Err(EngineError::Transient(
                    "Cloudflare RateLimiter RPC failed".to_string(),
                )),
            }
        })
    }
}
