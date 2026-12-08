#![allow(clippy::expect_used)]

use crate::build_router;
use crate::gateway::edge_guard::GatewayService;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use serde_json::{json, Map, Value};
use storeos_auth::{sign_hs256_jwt, AuthJwtClaims};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    Actor, AuthIdentityId, CurrencyCode, CustomerId, EngineError, Paise, RequestContext, ShopId,
    SubscriptionState, UlidId, UserId,
};
use storeos_mod_common::BillingInterval;
use storeos_store::{CreateStoreInput, StoreCurrencyInput, StoreService};
use storeos_subscription::MandateKind;
use tower_service::Service;

fn mint_jwt(state: &AppState, actor_type: &str, uid: &str, shop: Option<&ShopId>, now: i64) -> String {
    let iat = now.div_euclid(1_000);
    let claims = AuthJwtClaims {
        actor_id: uid.to_string(), actor_type: actor_type.to_string(), auth_identity_id: AuthIdentityId::new(),
        auth_provider: Some("emailpass".into()), shop_id: shop.cloned(), token_version: 1, mfa_enabled: false,
        mfa_challenge_completed_at: None, app_metadata: Map::new(), user_metadata: Map::new(),
        purpose: None, jti: None, entity_id: None, iat, exp: iat + 3_600,
    };
    sign_hs256_jwt(&claims, state.jwt_secret()).expect("jwt").expose_secret().to_string()
}

async fn call_j(router: &mut GatewayService<Router>, method: Method, uri: &str, headers: &[(&str, &str)], body: Option<Value>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "demo-merchant.example.com");
    for (k, v) in headers { b = b.header(*k, *v); }
    let req = match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(serde_json::to_vec(&v).expect("json"))).expect("req"),
        None => b.body(Body::empty()).expect("req"),
    };
    let resp = router.call(req).await.expect("call");
    let st = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("bytes");
    let val = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
    (st, val)
}

#[test]
fn billing_ops_admin_and_storefront_subscriptions_and_mandates_e2e() {
    futures::executor::block_on(async {
        let now = 1_780_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, owner, cid) = (ShopId::new(), UserId::new(), CustomerId::new());
        state.try_run_local({
            let (s, u, c) = (shop.clone(), owner.clone(), cid.clone());
            move |env| Box::pin(async move {
                let ctx = RequestContext::try_new(s.clone(), Actor::PlatformAdmin { user_id: u.clone() }, CurrencyCode::INR, SubscriptionState::Active)?;
                StoreService::create_store(env.store(), &env.event_sink, &ctx, CreateStoreInput {
                    name: "Sub Ops Shop".into(), slug: format!("sub-ops-{}", s.as_str()[..8].to_ascii_lowercase()),
                    primary_domain: Some("demo-merchant.example.com".into()), timezone: Some("Asia/Kolkata".into()),
                    default_sales_channel_id: None, default_region_id: None, default_location_id: None,
                    supported_currencies: vec![StoreCurrencyInput { currency_code: "inr".into(), is_default: true }],
                    supported_locales: vec!["en-IN".into()], metadata: Map::new(), company_id: None,
                    default_country_code: Some("IN".into()), store_mode: None, weight_unit: None, unit_system: None,
                    order_id_suffix: None, supported_locale_configs: None,
                }, now).await?;
                env.store().exec_batch_atomic(vec![
                    SqlStmt::new(
                        "INSERT INTO shop_memberships (id, shop_id, user_id, role_id, role_preset, custom_permissions_json, is_owner, is_active, token_version, created_at_ms, updated_at_ms) VALUES (?, ?, ?, NULL, 'owner', '[]', 1, 1, 1, ?, ?)",
                        vec![UlidId::new().as_str().into(), (&s).into(), u.as_str().into(), now.into(), now.into()],
                    ),
                    SqlStmt::new(
                        "CREATE TABLE IF NOT EXISTS customers (id TEXT PRIMARY KEY, shop_id TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'ACTIVE', gst_category TEXT NOT NULL DEFAULT 'UNREGISTERED', erased_at_ms INTEGER, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, deleted_at_ms INTEGER)",
                        vec![],
                    ),
                    SqlStmt::new(
                        "INSERT INTO customers (id, shop_id, status, gst_category, erased_at_ms, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, 'ACTIVE', 'UNREGISTERED', NULL, ?, ?, NULL)",
                        vec![c.as_str().into(), (&s).into(), now.into(), now.into()],
                    ),
                ]).await?;
                Ok::<_, EngineError>(())
            })
        }).await.expect("exec").expect("seed store");

        let jwt = mint_jwt(&state, "user", owner.as_str(), Some(&shop), now);
        let auth = format!("Bearer {jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_pk, pk_v) = call_j(&mut router, Method::POST, "/admin/api-keys", &h, Some(json!({
            "title": "SF Pub", "key_type": "publishable", "is_live": false,
            "allowed_origins": ["https://demo-merchant.example.com"], "allowed_domain_ids": [], "sales_channel_ids": []
        }))).await;
        assert_eq!(st_pk, StatusCode::CREATED, "pk: {pk_v}");
        let pk = pk_v.get("data").and_then(|d| d.get("token")).and_then(Value::as_str).expect("pk").to_string();

        let (st_sp, sp_v) = call_j(&mut router, Method::POST, "/admin/subscriptions/plans", &h, Some(json!({
            "slug": "coffee-monthly", "name": "Monthly Coffee", "is_public": true,
            "billing_interval": BillingInterval::Month, "interval_count": 1,
            "currency_code": CurrencyCode::INR, "base_amount_minor": Paise(49_900)
        }))).await;
        assert_eq!(st_sp, StatusCode::CREATED, "create sub plan: {sp_v}");
        assert_eq!(call_j(&mut router, Method::GET, "/admin/subscriptions/heatmap", &h, None).await.0, StatusCode::OK);

        let (st_man, man_v) = call_j(&mut router, Method::POST, "/admin/subscriptions/mandates", &h, Some(json!({
            "customer_id": cid.as_str(), "provider_id": "razorpay", "mandate_kind": MandateKind::UpiAutopay,
            "provider_mandate_ref": "auth_123", "provider_mandate_token": "tok_secret_xyz",
            "masked_instrument": "aarav@upi", "currency_code": CurrencyCode::INR, "max_amount_minor": Paise(200_000)
        }))).await;
        assert_eq!(st_man, StatusCode::CREATED, "register mandate: {man_v}");
        assert!(!man_v.to_string().contains("tok_secret_xyz"));
        let mid = man_v.get("data").and_then(|d| d.get("id")).and_then(Value::as_str).expect("mid").to_string();
        assert_eq!(call_j(&mut router, Method::POST, &format!("/admin/subscriptions/mandates/{mid}/activate"), &h, Some(json!({ "expected_version": 1 }))).await.0, StatusCode::OK);

        let (st_sf, sf_v) = call_j(&mut router, Method::GET, "/store/subscriptions/plans", &[("x-publishable-key", pk.as_str()), ("origin", "https://demo-merchant.example.com")], None).await;
        assert_eq!(st_sf, StatusCode::OK, "store sub plans: {sf_v}");
        assert!(sf_v.to_string().contains("coffee-monthly"));
    });
}
