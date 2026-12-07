//! Suite 3 (TDD): Concurrency Races (`RaceSqlStore`), Lock Contention, Signed Webhooks
//! (`HMAC` + `300s` replay + Dedup), Field Redaction & Decoupled Order/GST Invoice Attachment.
#![allow(clippy::expect_used)]

use crate::inputs::{
    AttachOrderAndGstInput, PauseSubscriptionInput, RegisterMandateInput, SubscribeCustomerInput,
    SubscriptionWebhookInput,
};
use crate::models::{CycleStatus, MandateKind, MandateUsageMode, SubscriptionStatus};
use crate::models_ops::PauseOption;
use crate::service::SubscriptionService;
use crate::test_sqlite::owner_ctx;
use crate::tests_plans_mandates::{
    create_plan, ist_ymd, monthly_plan_input, setup_store_env, test_keys,
};
use futures::executor::block_on;
use serde_json::{json, Map};
use std::rc::Rc;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::locking::{LinearizableLock, MemoryLockStore};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, GstInvoiceId, LinearizableKey, OrderId, Paise, PaymentId,
    RequestContext, SecretString, SubscriptionState,
};
use storeos_mod_common::to_filtered_json;

#[test]
fn race_sql_store_lock_contention_and_order_gst_attachment_work() {
    let (store, sink, shop, cust_a, _) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);
    let locks: Rc<dyn LinearizableLock> = Rc::new(MemoryLockStore::new());

    let mut plan_in = monthly_plan_input("race-plan", 100_000);
    plan_in.require_rbi_pre_debit_notice = Some(false);
    let plan = create_plan(&store, &sink, &shop, plan_in);

    let may1 = ist_ymd(2026, 5, 1);
    let mandate = block_on(SubscriptionService::register_mandate(
        &store, &sink, &owner, &keys,
        RegisterMandateInput {
            customer_id: cust_a.clone(), provider_id: "razorpay".into(),
            mandate_kind: MandateKind::UpiAutopay, usage_mode: MandateUsageMode::MultiUse,
            provider_mandate_ref: "m_race".into(), provider_mandate_token: SecretString::new("tok_race"),
            provider_customer_id: None, masked_instrument: "r@upi".into(),
            currency_code: CurrencyCode::INR, max_amount_minor: Paise(500_000),
            frequency_hint: None, valid_until_ms: None, customer_ip: None,
            activate_immediately: true, metadata: Map::new(),
        },
        may1,
    ))
    .expect("mandate");

    let sub = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_a), plan_id: plan.id, mandate_id: Some(mandate.id.clone()),
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", may1,
    ))
    .expect("sub")
    .subscription;

    // Lock contention blocks simultaneous billing sweep for same shop
    let sweep_key = LinearizableKey::SubscriptionSweepLease { shop_id: shop.clone() }
        .to_scoped_key()
        .expect("k");
    let held_owner = block_on(locks.acquire_lock(&sweep_key, 30)).expect("acq").expect("held");
    assert!(matches!(
        block_on(SubscriptionService::run_billing_sweep(&store, locks.clone(), &sink, &owner, "SUB", may1)),
        Err(EngineError::Conflict { .. })
    ));
    assert!(block_on(locks.release_lock(&sweep_key, &held_owner)).expect("rel"));

    // RaceSqlStore mid-flight version bump rolls back pause transaction atomically (0 orphan events!)
    let ev_before = store
        .query_scalar_i64("SELECT COUNT(*) FROM subscription_events WHERE subscription_id = ?", sub.id.as_str())
        .unwrap_or(0);
    store.arm_race_once(SqlStmt::new(
        "UPDATE customer_subscriptions SET version = version + 1 WHERE id = ? AND shop_id = ?",
        vec![(&sub.id).into(), (&shop).into()],
    ));
    assert!(matches!(
        block_on(SubscriptionService::pause_subscription(
            &store, &sink, &owner, &sub.id,
            PauseSubscriptionInput {
                expected_version: sub.version, pause_option: PauseOption::Immediately,
                pause_at_ms: None, auto_resume_at_ms: None, reason: Some("race".into()),
            },
            may1 + 5_000,
        )),
        Err(EngineError::Conflict { .. })
    ));
    let ev_after = store
        .query_scalar_i64("SELECT COUNT(*) FROM subscription_events WHERE subscription_id = ?", sub.id.as_str())
        .unwrap_or(0);
    assert_eq!(ev_before, ev_after, "OCC abort must rollback audit event insert");

    // Decoupled Order + GST invoice attachment via OCC
    let cyc = block_on(SubscriptionService::list_subscription_cycles(&store, &owner, &sub.id))
        .expect("cycles")
        .pop()
        .expect("init cycle");
    let oid = OrderId::new();
    let gid = GstInvoiceId::new();
    let attached = block_on(SubscriptionService::attach_order_and_gst_invoice(
        &store, &sink, &owner, &sub.id,
        AttachOrderAndGstInput {
            cycle_id: cyc.id.clone(), expected_cycle_version: cyc.version,
            order_id: oid.clone(), gst_invoice_id: Some(gid.clone()),
        },
        may1 + 10_000,
    ))
    .expect("attach");
    assert_eq!(attached.order_id, Some(oid));
    assert_eq!(attached.gst_invoice_id, Some(gid));

    assert!(matches!(
        block_on(SubscriptionService::attach_order_and_gst_invoice(
            &store, &sink, &owner, &sub.id,
            AttachOrderAndGstInput {
                cycle_id: cyc.id, expected_cycle_version: cyc.version,
                order_id: OrderId::new(), gst_invoice_id: None,
            },
            may1 + 11_000,
        )),
        Err(EngineError::Conflict { .. })
    ));
}

#[test]
fn signed_webhook_hmac_replay_300s_dedup_and_response_redaction_work() {
    let (store, sink, shop, cust_a, _) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);
    let locks: Rc<dyn LinearizableLock> = Rc::new(MemoryLockStore::new());

    let mut plan_in = monthly_plan_input("wh-plan", 100_000);
    plan_in.require_rbi_pre_debit_notice = Some(false);
    let plan = create_plan(&store, &sink, &shop, plan_in);

    let may1 = ist_ymd(2026, 5, 1);
    let mandate = block_on(SubscriptionService::register_mandate(
        &store, &sink, &owner, &keys,
        RegisterMandateInput {
            customer_id: cust_a.clone(), provider_id: "stripe".into(),
            mandate_kind: MandateKind::CardMit, usage_mode: MandateUsageMode::MultiUse,
            provider_mandate_ref: "sub_stripe_1".into(), provider_mandate_token: SecretString::new("pm_tok_1"),
            provider_customer_id: None, masked_instrument: "CARD **** 1111".into(),
            currency_code: CurrencyCode::INR, max_amount_minor: Paise(500_000),
            frequency_hint: None, valid_until_ms: None, customer_ip: None,
            activate_immediately: true, metadata: Map::new(),
        },
        may1,
    ))
    .expect("mandate");

    let sub = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_a), plan_id: plan.id, mandate_id: Some(mandate.id.clone()),
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", may1,
    ))
    .expect("sub")
    .subscription;

    let june1 = ist_ymd(2026, 6, 1);
    let sweep = block_on(SubscriptionService::run_billing_sweep(&store, locks.clone(), &sink, &owner, "SUB", june1))
        .expect("sweep");
    let cyc_id = sweep.mit_ready_cycles.first().expect("mit cycle").clone();

    let wh_ctx = RequestContext::try_new(
        shop.clone(),
        Actor::WebhookVerifier { shop_id: shop.clone(), provider: "stripe".into() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("wh ctx");
    let wh_secret = SecretString::new("whsec_live_secret_key_001");
    let body = serde_json::to_vec(&json!({
        "event_id": "evt_stripe_paid_001",
        "event_type": "subscription.charged",
        "subscription_id": sub.id.as_str(),
        "cycle_id": cyc_id.as_str(),
        "provider_payment_ref": "ch_live_999"
    }))
    .expect("json");
    let ts_secs = (june1 + 60_000) / 1_000;
    let signed_payload = format!("{ts_secs}.{}", std::str::from_utf8(&body).expect("utf8"));
    let v1_hex = compute_hmac_sha256_hex(wh_secret.expose_secret().as_bytes(), signed_payload.as_bytes()).expect("hmac");
    let hdr = format!("t={ts_secs},v1={v1_hex}");

    // Bad signature rejected
    assert!(matches!(
        block_on(SubscriptionService::process_subscription_webhook(
            &store, locks.as_ref(), &sink, &wh_ctx,
            SubscriptionWebhookInput {
                provider_id: "stripe", signature_header: "t=1,v1=deadbeef", timestamp_secs: None,
                raw_body: &body, webhook_secret: &wh_secret, max_skew_secs: 300, now_ms: june1 + 60_000,
            },
        )),
        Err(EngineError::Unauthorized(_))
    ));

    // Stale replay (> 300s skew) rejected
    assert!(matches!(
        block_on(SubscriptionService::process_subscription_webhook(
            &store, locks.as_ref(), &sink, &wh_ctx,
            SubscriptionWebhookInput {
                provider_id: "stripe", signature_header: &hdr, timestamp_secs: None,
                raw_body: &body, webhook_secret: &wh_secret, max_skew_secs: 300, now_ms: june1 + 400_000,
            },
        )),
        Err(EngineError::Unauthorized(_))
    ));

    // Valid webhook settles cycle to Paid + extends subscription to July 1
    let res1 = block_on(SubscriptionService::process_subscription_webhook(
        &store, locks.as_ref(), &sink, &wh_ctx,
        SubscriptionWebhookInput {
            provider_id: "stripe", signature_header: &hdr, timestamp_secs: None,
            raw_body: &body, webhook_secret: &wh_secret, max_skew_secs: 300, now_ms: june1 + 65_000,
        },
    ))
    .expect("wh ok");
    assert!(!res1.deduplicated_noop);
    let cyc_paid = block_on(SubscriptionService::list_subscription_cycles(&store, &owner, &sub.id))
        .expect("list")
        .into_iter()
        .find(|c| c.id == cyc_id)
        .expect("cyc");
    assert_eq!(cyc_paid.status, CycleStatus::Paid);
    let sub_after = block_on(SubscriptionService::retrieve_subscription(&store, &owner, &sub.id)).expect("sub after");
    assert_eq!(sub_after.status, SubscriptionStatus::Active);
    assert_eq!(sub_after.next_billing_at_ms, ist_ymd(2026, 7, 1));

    // Duplicate webhook deduped -> noop
    let res2 = block_on(SubscriptionService::process_subscription_webhook(
        &store, locks.as_ref(), &sink, &wh_ctx,
        SubscriptionWebhookInput {
            provider_id: "stripe", signature_header: &hdr, timestamp_secs: None,
            raw_body: &body, webhook_secret: &wh_secret, max_skew_secs: 300, now_ms: june1 + 70_000,
        },
    ))
    .expect("dedup ok");
    assert!(res2.deduplicated_noop);

    // Failed domain transition during webhook MUST NOT leave phantom dedup row -> retry succeeds!
    let retry_body = serde_json::to_vec(&json!({
        "event_id": "evt_stripe_retry_002",
        "event_type": "mandate.revoked",
        "mandate_id": mandate.id.as_str()
    }))
    .expect("json2");
    let signed2 = format!("{ts_secs}.{}", std::str::from_utf8(&retry_body).expect("utf8"));
    let v1_2 = compute_hmac_sha256_hex(wh_secret.expose_secret().as_bytes(), signed2.as_bytes()).expect("hmac2");
    let hdr2 = format!("t={ts_secs},v1={v1_2}");
    store.arm_race_once(SqlStmt::new(
        "UPDATE subscription_mandates SET version = version + 1 WHERE id = ? AND shop_id = ?",
        vec![(&mandate.id).into(), (&shop).into()],
    ));
    assert!(matches!(
        block_on(SubscriptionService::process_subscription_webhook(
            &store, locks.as_ref(), &sink, &wh_ctx,
            SubscriptionWebhookInput {
                provider_id: "stripe", signature_header: &hdr2, timestamp_secs: None,
                raw_body: &retry_body, webhook_secret: &wh_secret, max_skew_secs: 300, now_ms: june1 + 75_000,
            },
        )),
        Err(EngineError::Conflict { .. })
    ));
    let wh_retry_ok = block_on(SubscriptionService::process_subscription_webhook(
        &store, locks.as_ref(), &sink, &wh_ctx,
        SubscriptionWebhookInput {
            provider_id: "stripe", signature_header: &hdr2, timestamp_secs: None,
            raw_body: &retry_body, webhook_secret: &wh_secret, max_skew_secs: 300, now_ms: june1 + 76_000,
        },
    ))
    .expect("retry succeeds cleanly without phantom dedup");
    assert!(!wh_retry_ok.deduplicated_noop);

    // Response field redaction smoke check (`strip_restricted_fields`)
    let sensitive_json = json!({
        "id": sub_after.id,
        "provider_mandate_token_sealed": "v2:secret",
        "portal_client_secret_hmac": "hmac123",
        "customer_ip_hash": "hash123"
    });
    let redacted = to_filtered_json(&owner, &sensitive_json).expect("filter");
    assert!(redacted.get("provider_mandate_token_sealed").is_none());
    assert!(redacted.get("portal_client_secret_hmac").is_none());
    assert!(redacted.get("customer_ip_hash").is_none());
}
