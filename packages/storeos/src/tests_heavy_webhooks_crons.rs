#![allow(clippy::expect_used)]

use crate::crons::scheduler::{run_cron_tick, CronJob};
use crate::gateway::{build_gateway_router, GatewayConfig};
use crate::routes::webhooks::webhooks_router;
use crate::runtime::config::HeavyJobMode;
use crate::sagas::heavy_jobs::{
    dispatch_heavy_job, EnqueueHeavyJobInput, MockHeavyRunner,
};
use crate::state::AppState;
use crate::tests_fixtures::{json_str, seed_store_and_keys, setup_cart_and_stock};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use std::rc::Rc;
use storeos_inventory::{CreateReservationInput, InventoryService};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{Actor, CurrencyCode, EngineError, RequestContext, SubscriptionState};
use tower_service::Service;

fn sign_raw(secret: &str, ts_secs: i64, body: &[u8]) -> String {
    let mut msg = format!("{ts_secs}.").into_bytes();
    msg.extend_from_slice(body);
    compute_hmac_sha256_hex(secret.as_bytes(), &msg).expect("hmac")
}

async fn post_webhook_raw(
    router: &mut crate::gateway::edge_guard::GatewayService<axum::Router>,
    uri: &str,
    headers: &[(&str, &str)],
    raw_body: &[u8],
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("host", "demo-merchant.example.com")
        .header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = router
        .call(b.body(Body::from(raw_body.to_vec())).expect("req"))
        .await
        .expect("call");
    let st = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("bytes");
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (st, val)
}

#[test]
fn heavy_job_dispatch_never_includes_passwords_routes_per_switch_mode_and_completes_via_signed_webhook() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let now_secs = now.div_euclid(1_000);
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;

        let runner = MockHeavyRunner::default();
        let bad_res = state
            .try_run_local({
                let shop_c = shop.clone();
                let r_c = runner.clone();
                move |env| {
                    Box::pin(async move {
                        dispatch_heavy_job(
                            &env,
                            &r_c,
                            EnqueueHeavyJobInput {
                                shop_id: shop_c,
                                job_kind: "MONTHLY_CA_ZIP".into(),
                                requested_by: "admin_1".into(),
                                params: json!({ "b2_password": "leaked_password_123" }),
                                object_keys: vec![],
                                callback_url: None,
                            },
                        )
                        .await
                    })
                }
            })
            .await
            .expect("exec");
        assert!(matches!(bad_res, Err(EngineError::Validation { code: "SECRET_IN_HEAVY_JOB_PARAMS", .. })));

        let dispatched = state
            .try_run_local({
                let shop_c = shop.clone();
                let r_c = runner.clone();
                move |env| {
                    Box::pin(async move {
                        dispatch_heavy_job(
                            &env,
                            &r_c,
                            EnqueueHeavyJobInput {
                                shop_id: shop_c,
                                job_kind: "BULK_MEDIA_OPTIMIZE".into(),
                                requested_by: "admin_1".into(),
                                params: json!({ "batch_id": "bat_99", "target": "webp" }),
                                object_keys: vec!["cdn/s1/a.png".into()],
                                callback_url: Some("https://api.example.com/webhooks/internal/heavy-job".into()),
                            },
                        )
                        .await
                    })
                }
            })
            .await
            .expect("exec")
            .expect("dispatch ok");
        assert_eq!(dispatched.dispatch_mode, HeavyJobMode::GitHubActions);
        assert_eq!(dispatched.job_state, "DISPATCHED");
        assert!(runner.recorded_count() == 1);

        let mut router = build_gateway_router(state.clone(), webhooks_router(), GatewayConfig::default());
        let cb_body = serde_json::to_vec(&json!({
            "job_id": dispatched.job_id,
            "shop_id": shop.as_str(),
            "status": "COMPLETED",
            "r2_result_key": "exports/s1/ca-pack-202612.zip",
            "error_message": null
        }))
        .expect("json");
        let sig = sign_raw(state.webhook_secret().expose_secret(), now_secs, &cb_body);
        let ts_str = now_secs.to_string();

        let (st_cb, cb_val) = post_webhook_raw(
            &mut router,
            "/webhooks/internal/heavy-job",
            &[("x-webhook-timestamp", &ts_str), ("x-webhook-signature", &sig)],
            &cb_body,
        )
        .await;
        assert_eq!(st_cb, StatusCode::OK);
        assert_eq!(json_str(&cb_val, &["data", "job_state"]), Some("COMPLETED"));
        assert_eq!(
            json_str(&cb_val, &["data", "r2_result_key"]),
            Some("exports/s1/ca-pack-202612.zip")
        );
    });
}

#[test]
fn webhook_ingress_rejects_expired_or_future_timestamps_handles_rotated_secrets_and_acks_fast() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let now_secs = now.div_euclid(1_000);
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;
        let mut router = build_gateway_router(state.clone(), webhooks_router(), GatewayConfig::default());

        let raw = serde_json::to_vec(&json!({
            "event_id": "evt_1",
            "shop_id": shop.as_str(),
            "status": "captured"
        }))
        .expect("json");

        // Expired timestamp (400s old > 300s skew limit)
        let expired_ts = now_secs - 400;
        let expired_sig = sign_raw(state.webhook_secret().expose_secret(), expired_ts, &raw);
        let (st_exp, _) = post_webhook_raw(
            &mut router,
            "/webhooks/platform-billing/stripe",
            &[
                ("x-webhook-timestamp", &expired_ts.to_string()),
                ("x-webhook-signature", &expired_sig),
            ],
            &raw,
        )
        .await;
        assert_eq!(st_exp, StatusCode::UNAUTHORIZED);

        // Future timestamp (400s ahead > 300s skew limit)
        let future_ts = now_secs + 400;
        let future_sig = sign_raw(state.webhook_secret().expose_secret(), future_ts, &raw);
        let (st_fut, _) = post_webhook_raw(
            &mut router,
            "/webhooks/payment/razorpay",
            &[
                ("x-webhook-timestamp", &future_ts.to_string()),
                ("x-webhook-signature", &future_sig),
            ],
            &raw,
        )
        .await;
        assert_eq!(st_fut, StatusCode::UNAUTHORIZED);

        // Rotated secondary secret on /webhooks/internal/heavy-job works seamlessly
        let rotated_secret = "storeos_rotated_backup_webhook_key_2026";
        let rot_body = serde_json::to_vec(&json!({
            "job_id": "hj_missing_ok_probe",
            "shop_id": shop.as_str(),
            "status": "FAILED",
            "r2_result_key": null,
            "error_message": "OOM"
        }))
        .expect("json");
        let ts_str = now_secs.to_string();
        let rot_sig = sign_raw(rotated_secret, now_secs, &rot_body);
        let (st_rot, _) = post_webhook_raw(
            &mut router,
            "/webhooks/internal/heavy-job",
            &[
                ("x-webhook-timestamp", &ts_str),
                ("x-webhook-signature", &rot_sig),
                ("x-rotated-secret-hint", "v2"),
            ],
            &rot_body,
        )
        .await;
        assert_eq!(st_rot, StatusCode::NOT_FOUND, "rotated sig passed verification and queried job_id");

        // Fast-ack signed provider webhooks across payment, logistics & mailbox
        let ok_sig = sign_raw(state.webhook_secret().expose_secret(), now_secs, &raw);
        for ep in [
            "/webhooks/payment/razorpay",
            "/webhooks/logistics/delhivery",
            "/webhooks/mailbox/resend",
            "/webhooks/platform-billing/cashfree",
        ] {
            let (st_ok, body_ok) = post_webhook_raw(
                &mut router,
                ep,
                &[
                    ("x-webhook-timestamp", &ts_str),
                    ("x-webhook-signature", &ok_sig),
                ],
                &raw,
            )
            .await;
            assert_eq!(st_ok, StatusCode::OK, "webhook {ep} failed: {body_ok:?}");
            assert_eq!(body_ok.get("data").and_then(|d| d.get("acknowledged")).and_then(Value::as_bool), Some(true));
        }
    });
}

#[test]
fn cron_ticks_drain_outbox_reap_expired_holds_run_billing_sweep_and_expire_stuck_heavy_jobs() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;
        let (_cart_id, inv_item, loc_id) = setup_cart_and_stock(&state, &shop, now, true).await;

        state
            .try_run_local({
                let s = shop.clone();
                move |env| {
                    Box::pin(async move {
                        let sys_ctx = RequestContext::try_new(
                            s.clone(),
                            Actor::SystemJob { shop_id: Some(s.clone()), job_name: "seed_cron".into() },
                            CurrencyCode::INR,
                            SubscriptionState::Active,
                        )?;
                        let lock_store = Rc::new(crate::adapters::lock_store::OwnedLocalLockStore(env.clone()));
                        let coord = storeos_locking::LockCoordinator::new(lock_store);
                        let _ = InventoryService::create_reservations_locked(
                            env.store(),
                            &env.event_sink,
                            &coord,
                            &sys_ctx,
                            vec![CreateReservationInput {
                                inventory_item_id: inv_item,
                                location_id: loc_id,
                                order_id: None, cart_id: None, line_item_id: None,
                                idempotency_key: Some("exp_hold_1".into()),
                                quantity: 2, allow_backorder: false, is_allocated: false,
                                expected_version: None, ttl_ms: Some(1_000),
                                description: Some("Expired Hold".into()),
                                external_id: None, metadata: None,
                            }],
                            30,
                            now - 60_000,
                        )
                        .await?;
                        env.store()
                            .exec_batch_atomic(vec![
                                SqlStmt::new(
                                    "INSERT INTO outbox_events (id, shop_id, event_name, payload_json, event_group_id, status, created_at_ms)
                                     VALUES ('ob_cron_1', ?, 'order_group.created', '{}', NULL, 'PENDING', ?)",
                                    vec![(&s).into(), (now - 5_000).into()],
                                ),
                                SqlStmt::new(
                                    "INSERT INTO heavy_jobs (id, shop_id, job_kind, requested_by, params_sha256, dispatch_mode, job_state, r2_result_key, error_message, job_version, created_at_ms, updated_at_ms, expires_at_ms)
                                     VALUES ('hj_stuck_1', ?, 'BULK_VIDEO', 'admin', 'abc', 'github_actions', 'DISPATCHED', NULL, NULL, 1, ?, ?, ?)",
                                    vec![(&s).into(), (now - 10_000).into(), (now - 10_000).into(), (now - 1_000).into()],
                                ),
                            ])
                            .await?;
                        Ok::<_, EngineError>(())
                    })
                }
            })
            .await
            .expect("exec")
            .expect("seed cron state");

        let r2 = state
            .try_run_local(move |env| Box::pin(async move { run_cron_tick(&env, CronJob::Every2Mins, now).await }))
            .await
            .expect("exec")
            .expect("2m cron");
        assert!(r2.outbox_dispatched >= 1);

        let rh = state
            .try_run_local(move |env| Box::pin(async move { run_cron_tick(&env, CronJob::Hourly, now).await }))
            .await
            .expect("exec")
            .expect("hourly cron");
        assert!(rh.reaped_reservations >= 1);
        assert!(rh.expired_heavy_jobs >= 1);

        let rd = state
            .try_run_local(move |env| Box::pin(async move { run_cron_tick(&env, CronJob::DailyIstMidnight, now).await }))
            .await
            .expect("exec")
            .expect("daily cron");
        assert!(rd.billing_swept);
    });
}
