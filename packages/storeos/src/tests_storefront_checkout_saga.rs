#![allow(clippy::expect_used)]

use crate::gateway::{build_gateway_router, GatewayConfig};
use crate::routes::public_auth::public_auth_router;
use crate::routes::storefront::storefront_router;
use crate::runtime::config::TierPreset;
use crate::runtime::switch_router::UpdateRuntimeSwitchInput;
use crate::sagas::checkout::{
    complete_cart_checkout_saga, AuthorizePspRequest, AuthorizePspResponse, CheckoutPspTransport,
    CheckoutSagaInput,
};
use crate::state::AppState;
use crate::tests_fixtures::{
    call_json, json_str, mint_test_jwt, seed_store_and_keys, setup_cart_and_stock,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use storeos_cart::CartModuleService;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
    SubscriptionState,
};
use storeos_order::models::OrderPaymentMode;
use storeos_payment::models::PaymentMethodKind;

struct SpyPsp {
    should_fail: bool,
    invoked: Arc<AtomicBool>,
    saw_active_locks: Arc<AtomicBool>,
}

impl CheckoutPspTransport for SpyPsp {
    fn authorize_payment<'a>(
        &'a self,
        store: &'a dyn storeos_kernel::db::SqlStore,
        req: &'a AuthorizePspRequest,
    ) -> BoxLocal<'a, AuthorizePspResponse> {
        Box::pin(async move {
            self.invoked.store(true, Ordering::SeqCst);
            let row = store
                .query_one_opt(
                    "SELECT COUNT(*) AS cnt FROM orchestrator_locks WHERE lock_key LIKE ?",
                    vec![format!("%{}%", req.shop_id.as_str()).into()],
                )
                .await?;
            let cnt = row
                .and_then(|r| r.get("cnt").and_then(Value::as_i64))
                .unwrap_or(0);
            if cnt > 0 {
                self.saw_active_locks.store(true, Ordering::SeqCst);
            }
            if self.should_fail {
                return Err(EngineError::Transient("PSP gateway declined card".into()));
            }
            Ok(AuthorizePspResponse {
                provider_payment_id: "pay_rzp_12345".into(),
                verified_amount_minor: req.amount_minor,
                verified_currency: req.currency,
                method_kind: PaymentMethodKind::UpiIntent,
                utr_12digit: None,
            })
        })
    }
}

#[test]
fn auth_signup_and_login_uses_pbkdf2_on_cf_free_and_verifies_after_vps_switch() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;

        let app = Router::new().merge(public_auth_router());
        let mut router = build_gateway_router(state.clone(), app, GatewayConfig::default());

        let (st, reg_body) = call_json(
            &mut router,
            Method::POST,
            "/auth/customer/emailpass/register",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "email": "buyer1@example.in",
                "password": "Strong!Password#99"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert!(json_str(&reg_body, &["data", "token"]).is_some());

        let pw_cf: String = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let r = env
                        .store()
                        .query_one_opt(
                            "SELECT provider_metadata_json FROM provider_identities WHERE entity_id = 'buyer1@example.in' LIMIT 1",
                            vec![],
                        )
                        .await?
                        .expect("pi row");
                    let meta: Value = serde_json::from_str(
                        r.get("provider_metadata_json").and_then(Value::as_str).unwrap_or("{}"),
                    )
                    .expect("meta json");
                    Ok::<String, EngineError>(
                        meta.get("password").and_then(Value::as_str).unwrap_or("").to_string(),
                    )
                })
            })
            .await
            .expect("exec")
            .expect("query pw");
        assert!(
            pw_cf.starts_with("pbkdf2_sha256_v1$"),
            "CfFree MUST override Argon2idEdge to Pbkdf2Sha256, got: {pw_cf}"
        );

        state
            .try_run_local(move |env| {
                Box::pin(async move {
                    env.switch_router
                        .flip_tier(
                            env.store(),
                            &env.config,
                            UpdateRuntimeSwitchInput {
                                active_tier: TierPreset::SelfHostedVps,
                                outbox_mode: None,
                                heavy_job_mode: None,
                                password_kdf: None,
                                fallback_on_quota_pct: None,
                                expected_version: Some(1),
                            },
                            now + 1_000,
                        )
                        .await
                })
            })
            .await
            .expect("exec")
            .expect("flip vps");

        let (st_login, login_body) = call_json(
            &mut router,
            Method::POST,
            "/auth/customer/emailpass",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "email": "buyer1@example.in",
                "password": "Strong!Password#99"
            })),
        )
        .await;
        assert_eq!(st_login, StatusCode::OK, "old CfFree user must login after VPS switch");
        assert!(json_str(&login_body, &["data", "token"]).is_some());

        let (st_reg2, _) = call_json(
            &mut router,
            Method::POST,
            "/auth/customer/emailpass/register",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "email": "buyer2@example.in",
                "password": "Strong!Password#99"
            })),
        )
        .await;
        assert_eq!(st_reg2, StatusCode::CREATED);

        let pw_vps: String = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let r = env
                        .store()
                        .query_one_opt(
                            "SELECT provider_metadata_json FROM provider_identities WHERE entity_id = 'buyer2@example.in' LIMIT 1",
                            vec![],
                        )
                        .await?
                        .expect("pi2");
                    let meta: Value = serde_json::from_str(
                        r.get("provider_metadata_json").and_then(Value::as_str).unwrap_or("{}"),
                    )
                    .expect("meta json");
                    Ok::<String, EngineError>(
                        meta.get("password").and_then(Value::as_str).unwrap_or("").to_string(),
                    )
                })
            })
            .await
            .expect("exec")
            .expect("query pw2");
        assert!(pw_vps.starts_with("$argon2id$"), "VPS must use Argon2idStandard, got {pw_vps}");
    });
}

#[test]
fn checkout_saga_releases_locks_before_psp_call_places_order_records_platform_fee_and_emits_outbox() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, pk, _, _) = seed_store_and_keys(&state, now).await;
        let (cart_id, inv_item, loc_id) = setup_cart_and_stock(&state, &shop, now, true).await;

        let invoked = Arc::new(AtomicBool::new(false));
        let saw_locks = Arc::new(AtomicBool::new(false));
        let psp = SpyPsp {
            should_fail: false,
            invoked: Arc::clone(&invoked),
            saw_active_locks: Arc::clone(&saw_locks),
        };

        let shop_c = shop.clone();
        let cust_id = CustomerId::new();
        let cust_c = cust_id.clone();
        let group = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let sf_ctx = RequestContext::try_new(
                        shop_c.clone(),
                        Actor::PublishableStorefront {
                            key_id: PublishableKeyId::new(),
                            shop_id: shop_c.clone(),
                            customer_id: Some(cust_c.clone()),
                            sales_channel_id: None,
                            origin: "https://demo-merchant.example.com".into(),
                        },
                        CurrencyCode::INR,
                        SubscriptionState::Active,
                    )?;
                    let transferred = CartModuleService::transfer_cart_customer(
                        env.store(),
                        &env.event_sink,
                        &sf_ctx,
                        &cart_id,
                        &cust_c,
                        Some("buyer@example.in"),
                        Some("guest_sess_123456"),
                        now,
                    )
                    .await?;
                    complete_cart_checkout_saga(
                        &env,
                        &sf_ctx,
                        &psp,
                        CheckoutSagaInput {
                            cart_id,
                            expected_cart_version: transferred.cart.version,
                            payment_provider_id: "razorpay".into(),
                            payment_mode: OrderPaymentMode::Prepaid,
                            guest_session_token: None,
                            reservation_lines: vec![(inv_item, loc_id, 2)],
                            idempotency_key: "chk_1".into(),
                        },
                    )
                    .await
                })
            })
            .await
            .expect("exec")
            .expect("checkout ok");

        assert!(invoked.load(Ordering::SeqCst));
        assert!(!saw_locks.load(Ordering::SeqCst), "DB locks MUST be dropped before PSP HTTP call");
        assert_eq!(group.total_minor, 10_000);
        let first_order_id = group.orders.first().expect("order").order.id.as_str().to_string();

        let (outbox_cnt, fee_cnt) = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let ob = env
                        .store()
                        .query_one_opt("SELECT COUNT(*) AS c FROM outbox_events WHERE event_name = 'order_group.created'", vec![])
                        .await?.and_then(|r| r.get("c").and_then(Value::as_i64)).unwrap_or(0);
                    #[cfg(feature = "surface-billing-ops")]
                    let fc = env
                        .billing()
                        .query_one_opt("SELECT COUNT(*) AS c FROM platform_fee_ledger_entries WHERE source_ref_id = ?", vec![first_order_id.into()])
                        .await?.and_then(|r| r.get("c").and_then(Value::as_i64)).unwrap_or(0);
                    #[cfg(not(feature = "surface-billing-ops"))]
                    let fc = {
                        let _ = first_order_id;
                        0_i64
                    };
                    Ok::<(i64, i64), EngineError>((ob, fc))
                })
            })
            .await
            .expect("exec")
            .expect("counts");
        assert!(outbox_cnt >= 1);
        #[cfg(feature = "surface-billing-ops")]
        assert_eq!(fee_cnt, 1, "platform GMV fee must be recorded");
        #[cfg(not(feature = "surface-billing-ops"))]
        let _ = fee_cnt;

        let app = Router::new()
            .merge(public_auth_router())
            .merge(storefront_router());
        let cust_jwt = mint_test_jwt(&state, "customer", cust_id.as_str(), Some(cust_id.as_str()), Some(&shop), now);
        let auth_hdr = format!("Bearer {cust_jwt}");
        let mut router = build_gateway_router(state, app, GatewayConfig::default());
        let order_id_url = format!("/store/orders/{}/invoice-payload", group.orders.first().expect("ord").order.id);
        let (st_inv, inv_payload) = call_json(
            &mut router, Method::GET, &order_id_url,
            &[("x-publishable-key", &pk), ("origin", "https://demo-merchant.example.com"), ("authorization", &auth_hdr)],
            None,
        )
        .await;
        assert_eq!(st_inv, StatusCode::OK);
        assert!(json_str(&inv_payload, &["data", "verification_hmac"]).is_some());

        let (st_pre, pre_body) = call_json(
            &mut router, Method::POST, "/store/files/presign",
            &[("x-publishable-key", &pk), ("origin", "https://demo-merchant.example.com")],
            Some(json!({
                "purpose": "return_evidence", "file_name": "damaged-parcel.webp",
                "mime_type": "image/webp", "size_bytes": 42000
            })),
        )
        .await;
        assert_eq!(st_pre, StatusCode::OK);
        assert!(json_str(&pre_body, &["data", "upload_url"]).is_some());
    });
}

#[test]
fn checkout_saga_psp_failure_triggers_lifo_compensation_with_zero_outbox_events() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;
        let (cart_id, inv_item, loc_id) = setup_cart_and_stock(&state, &shop, now, false).await;

        state
            .try_run_local(|env| {
                Box::pin(async move {
                    env.store()
                        .exec_batch_atomic(vec![SqlStmt::new("DELETE FROM outbox_events", vec![])])
                        .await
                        .map(|_| ())
                })
            })
            .await
            .expect("exec")
            .expect("clear outbox");

        let invoked = Arc::new(AtomicBool::new(false));
        let saw_locks = Arc::new(AtomicBool::new(false));
        let psp = SpyPsp {
            should_fail: true,
            invoked: Arc::clone(&invoked),
            saw_active_locks: Arc::clone(&saw_locks),
        };

        let shop_c = shop.clone();
        let res = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let sf_ctx = RequestContext::try_new(
                        shop_c.clone(),
                        Actor::PublishableStorefront {
                            key_id: PublishableKeyId::new(),
                            shop_id: shop_c.clone(),
                            customer_id: None,
                            sales_channel_id: None,
                            origin: "https://demo-merchant.example.com".into(),
                        },
                        CurrencyCode::INR,
                        SubscriptionState::Active,
                    )?;
                    complete_cart_checkout_saga(
                        &env,
                        &sf_ctx,
                        &psp,
                        CheckoutSagaInput {
                            cart_id,
                            expected_cart_version: 2,
                            payment_provider_id: "razorpay".into(),
                            payment_mode: OrderPaymentMode::Prepaid,
                            guest_session_token: Some("guest_sess_123456".into()),
                            reservation_lines: vec![(inv_item, loc_id, 2)],
                            idempotency_key: "chk_fail_1".into(),
                        },
                    )
                    .await
                })
            })
            .await
            .expect("exec");

        assert!(res.is_err(), "PSP failure must abort checkout saga");
        assert!(invoked.load(Ordering::SeqCst));

        let (outbox_cnt, order_cnt, reserved_qty): (i64, i64, i64) = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let ob = env.store().query_one_opt("SELECT COUNT(*) AS c FROM outbox_events", vec![])
                        .await?.and_then(|r| r.get("c").and_then(Value::as_i64)).unwrap_or(0);
                    let ord = env.store().query_one_opt("SELECT COUNT(*) AS c FROM orders", vec![])
                        .await?.and_then(|r| r.get("c").and_then(Value::as_i64)).unwrap_or(0);
                    let resv = env.store().query_one_opt("SELECT COALESCE(SUM(reserved_quantity), 0) AS q FROM inventory_levels", vec![])
                        .await?.and_then(|r| r.get("q").and_then(Value::as_i64)).unwrap_or(0);
                    Ok::<_, EngineError>((ob, ord, resv))
                })
            })
            .await
            .expect("exec")
            .expect("assert rollback");

        assert_eq!(outbox_cnt, 0, "LIFO rollback MUST emit 0 outbox events");
        assert_eq!(order_cnt, 0, "failed PSP MUST create 0 orders");
        assert_eq!(reserved_qty, 0, "inventory reservation MUST be released cleanly");
    });
}
