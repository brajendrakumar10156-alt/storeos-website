#![allow(clippy::expect_used)]

use crate::gateway::auth_extractors::{MerchantAdminCtx, StorefrontCtx};
use crate::gateway::envelope::{mask_cross_tenant_error, ApiError, ApiResponse, CursorPageParams};
use crate::gateway::idempotency::IdemRequestMeta;
use crate::gateway::rate_limit_breaker::{
    validate_outbound_egress_url, CircuitBreaker, QuotaBucketRateLimiter,
};
use crate::gateway::{build_gateway_router, GatewayConfig};
use crate::state::AppState;
use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use storeos_kernel::types::EngineError;
use tower_service::Service;

fn json_str<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
}

fn json_i64(val: &Value, path: &[&str]) -> Option<i64> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_i64()
}

async fn read_json_body(resp: axum::response::Response) -> (StatusCode, HeaderMap, Value) {
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .expect("read body bytes");
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("valid json response")
    };
    (status, headers, val)
}

#[test]
fn rejects_duplicate_content_type_x_forwarded_proto_and_semicolon_dot_uri_yet_emits_security_headers_and_request_id() {
    futures::executor::block_on(async {
        let state = AppState::in_memory_for_test(1_778_000_000_000)
            .await
            .expect("app state");
        let app = build_gateway_router(
            state.clone(),
            Router::new().route(
                "/ping",
                get(|| async { ApiResponse::ok("req_1", json!({"pong": true})) }),
            ),
            GatewayConfig::default(),
        );

        let mut router = app.clone();
        let req_semi = Request::builder()
            .method(Method::GET)
            .uri("/ping;jsessionid=evil")
            .header("host", "shop.storeos.in")
            .body(Body::empty())
            .expect("req");
        let (st, hdrs, body) = read_json_body(router.call(req_semi).await.expect("call")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(json_str(&body, &["error", "code"]), Some("UNSAFE_REQUEST_URI"));
        assert!(hdrs.get("x-request-id").is_some(), "short-circuit must emit X-Request-Id");
        assert_eq!(
            hdrs.get("x-content-type-options").and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(hdrs.get("x-frame-options").and_then(|v| v.to_str().ok()), Some("DENY"));

        let req_dot = Request::builder()
            .method(Method::GET)
            .uri("/ping/%2e%2e/secret")
            .header("host", "shop.storeos.in")
            .body(Body::empty())
            .expect("req dot");
        let (st, hdrs, _) = read_json_body(router.call(req_dot).await.expect("call dot")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(hdrs.get("x-request-id").is_some());

        let req_dup_ct = Request::builder()
            .method(Method::POST)
            .uri("/ping")
            .header("host", "shop.storeos.in")
            .header("content-type", "application/json")
            .header("content-type", "text/plain")
            .body(Body::from("{}"))
            .expect("req dup ct");
        let (st, hdrs, body) = read_json_body(router.call(req_dup_ct).await.expect("call dup ct")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(
            json_str(&body, &["error", "code"]),
            Some("DUPLICATE_CRITICAL_HEADER")
        );
        assert!(hdrs.get("x-request-id").is_some());

        let req_dup_xfp = Request::builder()
            .method(Method::GET)
            .uri("/ping")
            .header("host", "shop.storeos.in")
            .header("x-forwarded-proto", "https")
            .header("x-forwarded-proto", "http")
            .body(Body::empty())
            .expect("req xfp");
        let (st, hdrs, _) = read_json_body(router.call(req_dup_xfp).await.expect("call xfp")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(hdrs.get("x-request-id").is_some());

        let req_exp = Request::builder()
            .method(Method::POST)
            .uri("/ping")
            .header("host", "shop.storeos.in")
            .header("expect", "100-continue")
            .body(Body::from("{}"))
            .expect("req exp");
        let (st, hdrs, _) = read_json_body(router.call(req_exp).await.expect("call exp")).await;
        assert_eq!(st, StatusCode::EXPECTATION_FAILED);
        assert!(hdrs.get("x-request-id").is_some());
        assert!(state.recent_audit_logs().len() >= 5, "short-circuits must record audit logs");

        let req_opt = Request::builder()
            .method(Method::OPTIONS)
            .uri("/ping")
            .header("host", "shop.storeos.in")
            .header("origin", "https://shop.storeos.in")
            .body(Body::empty())
            .expect("req opt");
        let (st, hdrs, _) = read_json_body(router.call(req_opt).await.expect("call opt")).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert_eq!(hdrs.get("vary").and_then(|v| v.to_str().ok()), Some("Origin"));
    });
}

#[test]
fn enforces_idempotency_key_sha256_mismatch_400_race_409_and_2xx_replay() {
    futures::executor::block_on(async {
        let state = AppState::in_memory_for_test(1_778_000_000_000)
            .await
            .expect("app state");
        let exec_hits = Arc::new(AtomicU32::new(0));
        let hits_clone = Arc::clone(&exec_hits);

        let handler_router = Router::new().route(
            "/idem-op",
            post(move |State(st): State<AppState>, req: axum::extract::Request| {
                let hits = Arc::clone(&hits_clone);
                async move {
                    let idem_key = req
                        .headers()
                        .get("idempotency-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let method = req.method().as_str().to_string();
                    let path = req.uri().path().to_string();
                    let body_bytes = to_bytes(req.into_body(), 1024 * 1024)
                        .await
                        .unwrap_or_default();
                    let meta = IdemRequestMeta::new(&method, &path, "", &body_bytes);
                    let res = st
                        .with_idempotency("shop_global", idem_key.as_deref(), &meta, move || {
                            Box::pin(async move {
                                let count = hits.fetch_add(1, Ordering::SeqCst) + 1;
                                Ok((StatusCode::CREATED, json!({"created_call": count})))
                            })
                        })
                        .await;
                    match res {
                        Ok((status, val, replayed)) => {
                            ApiResponse::with_replay_status("req_idem", status, val, replayed)
                        }
                        Err(e) => ApiError::from(e).into_response_with_id("req_idem"),
                    }
                }
            }),
        );
        let mut router = build_gateway_router(state.clone(), handler_router, GatewayConfig::default());

        let req1 = Request::builder()
            .method(Method::POST)
            .uri("/idem-op")
            .header("host", "shop.storeos.in")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-100")
            .body(Body::from(r#"{"amount":500}"#))
            .expect("req1");
        let (st1, hdr1, body1) = read_json_body(router.call(req1).await.expect("call1")).await;
        assert_eq!(st1, StatusCode::CREATED);
        assert_eq!(json_i64(&body1, &["data", "created_call"]), Some(1));
        assert!(hdr1.get("idempotency-replayed").is_none());

        let req2 = Request::builder()
            .method(Method::POST)
            .uri("/idem-op")
            .header("host", "shop.storeos.in")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-100")
            .body(Body::from(r#"{"amount":500}"#))
            .expect("req2");
        let (st2, hdr2, body2) = read_json_body(router.call(req2).await.expect("call2")).await;
        assert_eq!(st2, StatusCode::CREATED);
        assert_eq!(json_i64(&body2, &["data", "created_call"]), Some(1));
        assert_eq!(
            hdr2.get("idempotency-replayed").and_then(|v| v.to_str().ok()),
            Some("true")
        );
        assert_eq!(exec_hits.load(Ordering::SeqCst), 1);

        let req3 = Request::builder()
            .method(Method::POST)
            .uri("/idem-op")
            .header("host", "shop.storeos.in")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-100")
            .body(Body::from(r#"{"amount":999}"#))
            .expect("req3");
        let (st3, _, body3) = read_json_body(router.call(req3).await.expect("call3")).await;
        assert_eq!(st3, StatusCode::BAD_REQUEST);
        assert_eq!(
            json_str(&body3, &["error", "code"]),
            Some("IDEMPOTENCY_PAYLOAD_MISMATCH")
        );

        state
            .seed_in_progress_idempotency(
                "shop_global",
                "idem-race",
                &IdemRequestMeta::new("POST", "/idem-op", "", br#"{"a":1}"#),
            )
            .await
            .expect("seed race");
        let req4 = Request::builder()
            .method(Method::POST)
            .uri("/idem-op")
            .header("host", "shop.storeos.in")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-race")
            .body(Body::from(r#"{"a":1}"#))
            .expect("req4");
        let (st4, _, body4) = read_json_body(router.call(req4).await.expect("call4")).await;
        assert_eq!(st4, StatusCode::CONFLICT);
        assert_eq!(
            json_str(&body4, &["error", "code"]),
            Some("IDEMPOTENCY_IN_FLIGHT")
        );
    });
}

#[test]
fn enforces_rate_limit_headers_429_and_egress_ssrf_private_ip_block() {
    futures::executor::block_on(async {
        let state = AppState::in_memory_for_test(1_778_000_000_000)
            .await
            .expect("app state");
        let cfg = GatewayConfig {
            rate_limit_capacity: 2,
            rate_limit_leak_per_sec: 1,
            ..Default::default()
        };

        let mut router = build_gateway_router(
            state,
            Router::new().route("/rl", get(|| async { ApiResponse::ok("req_rl", json!({"ok": true})) })),
            cfg,
        );

        for idx in 0..2 {
            let req = Request::builder()
                .method(Method::GET)
                .uri("/rl")
                .header("host", "shop.storeos.in")
                .body(Body::empty())
                .expect("rl req");
            let (st, hdrs, _) = read_json_body(router.call(req).await.expect("rl ok")).await;
            assert_eq!(st, StatusCode::OK, "call {idx} allowed");
            assert_eq!(
                hdrs.get("ratelimit-limit").and_then(|v| v.to_str().ok()),
                Some("2")
            );
            assert!(hdrs.get("ratelimit-remaining").is_some());
            assert!(hdrs.get("ratelimit-reset").is_some());
        }

        let req_429 = Request::builder()
            .method(Method::GET)
            .uri("/rl")
            .header("host", "shop.storeos.in")
            .body(Body::empty())
            .expect("rl 429");
        let (st, hdrs, body) = read_json_body(router.call(req_429).await.expect("call 429")).await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(json_str(&body, &["error", "code"]), Some("RATE_LIMITED"));
        assert!(hdrs.get("retry-after").is_some());
        assert_eq!(
            hdrs.get("ratelimit-remaining").and_then(|v| v.to_str().ok()),
            Some("0")
        );

        for bad in [
            "http://127.0.0.1:8080/hook",
            "https://127.0.0.1/hook",
            "http://169.254.169.254/latest/meta-data",
            "https://10.0.2.15/internal",
            "https://192.168.1.50/router",
            "https://172.16.0.1/admin",
            "https://[::1]/local",
            "file:///etc/passwd",
            "https://metadata.google.internal/computeMetadata/v1",
        ] {
            assert!(validate_outbound_egress_url(bad, false).is_err(), "SSRF must block {bad}");
        }
        assert!(validate_outbound_egress_url("https://api.razorpay.com/v1/webhooks", false).is_ok());

        let cb = CircuitBreaker::default();
        for _ in 0..5 {
            cb.record_failure("psp.example.com", 1_000);
        }
        assert!(matches!(
            cb.check("psp.example.com", 1_005),
            Err(EngineError::CircuitOpen { retry_after_secs, .. }) if retry_after_secs <= 300
        ));
        let _limiter = QuotaBucketRateLimiter::new(10, 2);
    });
}

#[test]
fn maps_errors_safely_hiding_internal_500_and_returning_404_for_cross_tenant_idor() {
    let internal = EngineError::Permanent("SELECT * FROM auth_identities password_hash='$argon2id$leak'".into());
    let (st, hdrs, body) = futures::executor::block_on(read_json_body(
        ApiError::from(internal).into_response_with_id("req_err_1"),
    ));
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(json_str(&body, &["error", "code"]), Some("INTERNAL_ERROR"));
    let msg = json_str(&body, &["error", "message"]).unwrap_or("");
    assert!(!msg.contains("argon2id") && !msg.contains("auth_identities") && !msg.contains("SELECT"));
    assert!(hdrs.get("x-request-id").is_some());

    let masked = mask_cross_tenant_error(
        EngineError::Forbidden {
            resource: "order".into(),
            operation: "read".into(),
        },
        "order",
        "ord_other_shop",
    );
    let (st_404, _, body_404) = futures::executor::block_on(read_json_body(
        ApiError::from(masked).into_response_with_id("req_idor"),
    ));
    assert_eq!(st_404, StatusCode::NOT_FOUND);
    assert_eq!(json_str(&body_404, &["error", "code"]), Some("NOT_FOUND"));

    let page = CursorPageParams {
        cursor: None,
        limit: Some(500),
    };
    assert_eq!(page.clamped_limit(), 100);
    let encoded = CursorPageParams::encode_cursor(1_778_000_000_000, "ord_123");
    assert_eq!(
        CursorPageParams::decode_cursor(&encoded).expect("decode cursor"),
        (1_778_000_000_000, "ord_123".to_string())
    );

    let _st_type = std::any::type_name::<StorefrontCtx>();
    let _adm_type = std::any::type_name::<MerchantAdminCtx>();
}
