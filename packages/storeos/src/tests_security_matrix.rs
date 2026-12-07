#![allow(clippy::expect_used)]

use crate::gateway::edge_guard::GatewayService;
use crate::gateway::envelope::ApiError;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use serde_json::{json, Map, Value};
use storeos_auth::{sign_hs256_jwt, AuthJwtClaims};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    Actor, AuthIdentityId, CurrencyCode, EngineError, RequestContext, ShopId, SubscriptionState,
    UlidId, UserId,
};
use storeos_store::{CreateStoreInput, StoreCurrencyInput, StoreService};
use tower_service::Service;

async fn seed_owner_membership(state: &AppState, shop_id: &ShopId, owner_id: &UserId, now_ms: i64) {
    let s = shop_id.clone();
    let u = owner_id.clone();
    state
        .try_run_local(move |env| {
            Box::pin(async move {
                env.store()
                    .exec_batch_atomic(vec![SqlStmt::new(
                        "INSERT INTO shop_memberships (
                            id, shop_id, user_id, role_id, role_preset, custom_permissions_json,
                            is_owner, is_active, token_version, created_at_ms, updated_at_ms
                         ) VALUES (?, ?, ?, NULL, 'owner', '[]', 1, 1, 1, ?, ?)",
                        vec![
                            UlidId::new().as_str().into(),
                            (&s).into(),
                            u.as_str().into(),
                            now_ms.into(),
                            now_ms.into(),
                        ],
                    )])
                    .await?;
                Ok::<_, EngineError>(())
            })
        })
        .await
        .expect("exec")
        .expect("seed owner membership");
}

async fn seed_second_store(state: &AppState, now_ms: i64) -> (ShopId, UserId) {
    let (shop_b, owner_b) = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let shop_b = ShopId::new();
                let owner_b = UserId::new();
                let ctx = RequestContext::try_new(
                    shop_b.clone(),
                    Actor::PlatformAdmin {
                        user_id: owner_b.clone(),
                    },
                    CurrencyCode::INR,
                    SubscriptionState::Active,
                )?;
                let _ = StoreService::create_store(
                    env.store(),
                    &env.event_sink,
                    &ctx,
                    CreateStoreInput {
                        name: "Shop B Matrix".into(),
                        slug: "shop-b-matrix".into(),
                        primary_domain: Some("shop-b-matrix.example.com".into()),
                        timezone: Some("Asia/Kolkata".into()),
                        default_sales_channel_id: None,
                        default_region_id: None,
                        default_location_id: None,
                        supported_currencies: vec![StoreCurrencyInput {
                            currency_code: "inr".into(),
                            is_default: true,
                        }],
                        supported_locales: vec!["en-IN".into()],
                        metadata: Map::new(),
                        company_id: None,
                        default_country_code: Some("IN".into()),
                        store_mode: None,
                        weight_unit: None,
                        unit_system: None,
                        order_id_suffix: None,
                        supported_locale_configs: None,
                    },
                    now_ms,
                )
                .await?;
                Ok::<_, EngineError>((shop_b, owner_b))
            })
        })
        .await
        .expect("exec")
        .expect("seed second store");
    seed_owner_membership(state, &shop_b, &owner_b, now_ms).await;
    (shop_b, owner_b)
}

fn mint_platform_jwt_with_perms(state: &AppState, perms: Vec<&str>, now_ms: i64) -> String {
    let iat = now_ms.div_euclid(1_000);
    let mut app_meta = Map::new();
    app_meta.insert("platform_permissions".into(), json!(perms));
    let claims = AuthJwtClaims {
        actor_id: UserId::new().to_string(),
        actor_type: "platform_admin".into(),
        auth_identity_id: AuthIdentityId::new(),
        auth_provider: Some("emailpass".into()),
        shop_id: None,
        token_version: 1,
        mfa_enabled: false,
        mfa_challenge_completed_at: None,
        app_metadata: app_meta,
        user_metadata: Map::new(),
        purpose: None,
        jti: None,
        entity_id: None,
        iat,
        exp: iat + 3_600,
    };
    sign_hs256_jwt(&claims, state.jwt_secret())
        .expect("jwt")
        .expose_secret()
        .to_string()
}

#[test]
fn security_matrix_blocks_forged_shop_empty_origin_wildcard_scope_and_masks_idor_404() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop_a, pub_key_a, _sec_key_a, owner_a) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop_a, &owner_a, now).await;
        let (shop_b, owner_b) = seed_second_store(&state, now).await;

        let jwt_a = mint_test_jwt(
            &state,
            "user",
            owner_a.as_str(),
            None,
            Some(&shop_a),
            now,
        );
        let jwt_b = mint_test_jwt(
            &state,
            "user",
            owner_b.as_str(),
            None,
            Some(&shop_b),
            now,
        );
        let wild_plat = mint_platform_jwt_with_perms(&state, vec!["*:*"], now);

        let mut router: GatewayService<Router> =
            crate::build_router(state.clone(), GatewayConfig::default());

        // Seed product in Shop A via unified router
        let (st_p, body_p) = call_json(
            &mut router,
            Method::POST,
            "/admin/products",
            &[("authorization", &format!("Bearer {jwt_a}"))],
            Some(json!({ "title": "Matrix Shield Tee", "mrp_minor": 49900 })),
        )
        .await;
        assert_eq!(st_p, StatusCode::CREATED, "create product failed: {body_p:?}");
        let prod_a_id = json_str(&body_p, &["data", "id"]).expect("prod id").to_string();

        // 1. Forged x-shop-id header rejected 403
        let (st_forge, _) = call_json(
            &mut router,
            Method::GET,
            "/admin/orders",
            &[
                ("authorization", &format!("Bearer {jwt_a}")),
                ("x-shop-id", shop_b.as_str()),
            ],
            None,
        )
        .await;
        assert_eq!(st_forge, StatusCode::FORBIDDEN);

        // 2. Cross-tenant product mutation masked as 404 (IDOR protection)
        let (st_idor, _) = call_json(
            &mut router,
            Method::PATCH,
            &format!("/admin/products/{prod_a_id}"),
            &[("authorization", &format!("Bearer {jwt_b}"))],
            Some(json!({ "title": "Tampered", "expected_version": 1 })),
        )
        .await;
        assert_eq!(st_idor, StatusCode::NOT_FOUND);

        // 3. Wildcard *:* platform JWT rejected 403
        let (st_wild, _) = call_json(
            &mut router,
            Method::GET,
            "/platform/runtime/quota-status",
            &[("authorization", &format!("Bearer {wild_plat}"))],
            None,
        )
        .await;
        assert_eq!(st_wild, StatusCode::FORBIDDEN);

        // 4. Empty allowed_origins on publishable key fails closed with 403
        state
            .try_run_local({
                let s = shop_a.clone();
                move |env| {
                    Box::pin(async move {
                        env.store()
                            .exec_batch_atomic(vec![SqlStmt::new(
                                "UPDATE api_keys SET allowed_origins_json = '[]' WHERE shop_id = ? AND type = 'publishable'",
                                vec![(&s).into()],
                            )])
                            .await?;
                        Ok::<_, EngineError>(())
                    })
                }
            })
            .await
            .expect("exec")
            .expect("clear origins");

        let (st_pk, _) = call_json(
            &mut router,
            Method::GET,
            "/store/products",
            &[
                ("x-publishable-key", &pub_key_a),
                ("origin", "https://demo-merchant.example.com"),
            ],
            None,
        )
        .await;
        assert_eq!(st_pk, StatusCode::FORBIDDEN);
    });
}

#[test]
fn security_matrix_enforces_pre_parse_413_webhook_cap_and_redacts_internal_500_errors() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let _ = seed_store_and_keys(&state, now).await;
        let cfg = GatewayConfig {
            admin_webhook_body_limit_bytes: 256,
            ..Default::default()
        };
        let mut router = crate::build_router(state.clone(), cfg);

        // Oversized malformed non-JSON webhook rejected pre-parse with 413 + X-Request-Id + sec headers
        let oversized = vec![b'X'; 512];
        let req = Request::builder()
            .method(Method::POST)
            .uri("/webhooks/payment/razorpay")
            .header("host", "demo-merchant.example.com")
            .body(Body::from(oversized))
            .expect("req");
        let resp = router.call(req).await.expect("call");
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(resp.headers().get("x-request-id").is_some());
        assert_eq!(
            resp.headers()
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );

        // Internal SQL / secret error strings NEVER leak in 500 JSON responses
        let raw_err = EngineError::Permanent(
            "sqlite error: CREATE TABLE outbox_events failed near secret='super_secret_token_99'"
                .to_string(),
        );
        let err_resp = ApiError::from(raw_err).into_response_with_id("req_matrix_500");
        assert_eq!(err_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = to_bytes(err_resp.into_body(), 64 * 1024)
            .await
            .expect("err bytes");
        let body_text = String::from_utf8_lossy(&bytes);
        for forbidden in ["CREATE TABLE", "outbox_events", "sqlite", "super_secret_token_99"] {
            assert!(
                !body_text.contains(forbidden),
                "leaked internal token '{forbidden}' in 500 body: {body_text}"
            );
        }

        // Health endpoint works cleanly through build_router
        let (st_health, body_health) = call_json(&mut router, Method::GET, "/health", &[], None).await;
        assert_eq!(st_health, StatusCode::OK);
        assert_eq!(json_str(&body_health, &["data", "status"]), Some("ok"));
    });
}

#[test]
fn four_pillar_auto_hybrid_quota_failover_and_switch_flip_work_through_build_router() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let _ = seed_store_and_keys(&state, now).await;
        let plat_jwt = mint_platform_jwt_with_perms(
            &state,
            vec!["platform_runtime:read", "platform_runtime:update"],
            now,
        );
        let mut router = crate::build_router(state.clone(), GatewayConfig::default());

        // Trigger 85%+ quota pressure -> AutoProtect85 shedding + 4x cache TTL (240s)
        state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let _ = env
                        .quota_detector
                        .record_observation(env.store(), "global", 86_000, None, now)
                        .await?;
                    Ok::<_, EngineError>(())
                })
            })
            .await
            .expect("exec")
            .expect("quota load");

        let (st_q, body_q) = call_json(
            &mut router,
            Method::GET,
            "/platform/runtime/quota-status",
            &[("authorization", &format!("Bearer {plat_jwt}"))],
            None,
        )
        .await;
        assert_eq!(st_q, StatusCode::OK);
        assert_eq!(
            json_str(&body_q, &["data", "severity"]),
            Some("auto_protect85")
        );
        assert_eq!(
            body_q
                .get("data")
                .and_then(|d| d.get("telemetry_shed"))
                .and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            body_q
                .get("data")
                .and_then(|d| d.get("storefront_cache_ttl_secs"))
                .and_then(Value::as_u64),
            Some(240)
        );

        // Live runtime flip to self_hosted_vps reflects immediately on /ready without restart
        let (st_sw, _) = call_json(
            &mut router,
            Method::POST,
            "/platform/runtime/switch",
            &[("authorization", &format!("Bearer {plat_jwt}"))],
            Some(json!({ "active_tier": "self_hosted_vps" })),
        )
        .await;
        assert_eq!(st_sw, StatusCode::OK);

        let (st_rdy, body_rdy) = call_json(&mut router, Method::GET, "/ready", &[], None).await;
        assert_eq!(st_rdy, StatusCode::OK);
        assert_eq!(json_str(&body_rdy, &["data", "tier"]), Some("self_hosted_vps"));
        assert_eq!(
            json_str(&body_rdy, &["data", "outbox_mode"]),
            Some("native_tokio")
        );
        assert_eq!(
            json_str(&body_rdy, &["data", "heavy_job_mode"]),
            Some("native_vps")
        );

        let _ = ApiError::from(EngineError::Unauthorized("probe".into())).into_response();
    });
}
