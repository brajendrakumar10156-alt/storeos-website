//! Real SQLite + `RaceSqlStore` concurrency + Scoped RBAC + Signed Webhook (+/-300s Replay
//! Window & Multi-Secret Key Rotation) TDD tests.
#![allow(clippy::expect_used)]

use crate::inputs::{CreatePlatformPlanInput, RegisterPlatformMandateInput, StartTenantSubscriptionInput};
use crate::models::{PlatformCryptoKeys, PlatformMandateKind, PlatformSubscriptionState};
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_mandates::PlatformMandateRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service::PlatformBillingService;
use crate::test_sqlite::{bootstrap_all, founder_ctx, owner_ctx};
use futures::executor::block_on;
use serde_json::{json, Map};
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, Paise, RequestContext, SecretString, ShopId,
    SubscriptionState, UserId,
};
use storeos_mod_common::BillingInterval;

fn test_keys() -> PlatformCryptoKeys {
    PlatformCryptoKeys {
        master_seal_key: SecretString::new("0123456789abcdef0123456789abcdef".to_string()),
        hmac_index_key: SecretString::new("fedcba9876543210fedcba9876543210".to_string()),
    }
}

fn webhook_ctx(shop: &ShopId, provider: &str) -> RequestContext {
    RequestContext::try_new(
        shop.clone(),
        Actor::WebhookVerifier {
            shop_id: shop.clone(),
            provider: provider.to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("webhook ctx")
}

#[test]
fn signed_webhooks_replay_window_rotation_and_race_dedup_work() {
    let now = 1_778_000_000_000_i64;
    let now_secs = now / 1_000;
    let (store, sink) = bootstrap_all(now);
    let shop = ShopId::new();
    let _founder = founder_ctx(&shop);
    let owner = owner_ctx(&shop, SubscriptionState::Active);
    let keys = test_keys();

    // Scoped admin WITH `platform_plan:create` works; `*:*` is rejected!
    let scoped_plan_creator = RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin { user_id: UserId::new() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("ctx")
    .with_platform_permissions(vec!["platform_plan:create".to_string()]);
    let illegal_wildcard = RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin { user_id: UserId::new() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("ctx")
    .with_platform_permissions(vec!["*:*".to_string()]);

    let plan_in = CreatePlatformPlanInput {
        plan_key: "wh_plan".to_string(),
        display_name: "Webhook Plan".to_string(),
        description: None,
        sort_order: Some(1),
        is_active: Some(true),
        is_public: Some(true),
        is_legacy_only: Some(false),
        billing_interval: BillingInterval::Month,
        interval_count: 1,
        follow_calendar_months: false,
        anchor_day_policy: None,
        custom_anchor_day: None,
        trial_days: Some(0),
        trial_requires_mandate: false,
        intro_price_minor: None,
        intro_cycles: None,
        grace_period_days: None,
        max_dunning_attempts: None,
        require_rbi_pre_debit: None,
        pre_debit_lead_hours: None,
        auto_debit_afa_limit_minor: None,
        default_currency: CurrencyCode::INR,
        price_minor: Paise(50_000),
        prices: BTreeMap::new(),
        sac_code: Some("998314".to_string()),
        gst_rate_bps: Some(1800),
        tax_inclusive: Some(false),
        platform_fee_mode: None,
        platform_fee_bps: Some(0),
        platform_fee_flat_minor: None,
        platform_fee_min_minor: None,
        platform_fee_max_minor: None,
        platform_fee_tiers: Vec::new(),
        max_staff: Some(5),
        max_products: Some(100),
        max_locations: Some(1),
        max_custom_domains: Some(0),
        max_webhooks: Some(2),
        b2_storage_quota_bytes: None,
        max_single_video_bytes: None,
        d1_storage_quota_bytes: None,
        d1_monthly_writes_limit: None,
        ai_monthly_builds_limit: Some(5),
        ai_monthly_tokens_limit: None,
        api_rpm_limit: None,
        api_monthly_requests_limit: None,
        emails_monthly_limit: None,
        feature_flags: BTreeMap::new(),
        custom_quotas: BTreeMap::new(),
        overage_rates: BTreeMap::new(),
        metadata: Map::new(),
    };

    assert!(matches!(
        block_on(PlatformBillingService::create_plan(
            &store, &sink, &illegal_wildcard, plan_in.clone(), now,
        )),
        Err(EngineError::Forbidden { .. })
    ));
    let _ = block_on(PlatformBillingService::create_plan(
        &store, &sink, &scoped_plan_creator, plan_in, now,
    ))
    .expect("scoped plan create");

    let mandate = block_on(PlatformBillingService::register_mandate(
        &store,
        &sink,
        &owner,
        &keys,
        RegisterPlatformMandateInput {
            shop_id: shop.clone(),
            provider_id: "razorpay".into(),
            mandate_kind: PlatformMandateKind::UpiAutopay,
            raw_mandate_ref: "wh_mref_1".into(),
            raw_mandate_token: "wh_tok_1".into(),
            raw_provider_customer_id: None,
            masked_instrument: "wh@okicici".into(),
            currency_code: CurrencyCode::INR,
            max_amount_minor: Paise(500_000),
            valid_until_ms: None,
            activate_immediately: false,
            metadata: Map::new(),
        },
        now,
    ))
    .expect("mandate");

    let started = block_on(PlatformBillingService::start_tenant_subscription(
        &store,
        None,
        &sink,
        &owner,
        &keys,
        StartTenantSubscriptionInput {
            shop_id: shop.clone(),
            plan_key: "wh_plan".into(),
            plan_version: None,
            currency_code: None,
            override_contracted_price_minor: None,
            is_grandfathered: None,
            mandate_id: None,
            coupon_code: None,
            gst_treatment: None,
            buyer_country_code: Some("IN".into()),
            buyer_state_code: Some("27".into()),
            buyer_gstin: None,
            b2b_net_terms_days: None,
            timezone: None,
            timezone_offset_secs: None,
            anchor_day_policy: None,
            custom_anchor_day: None,
            follow_calendar_months: None,
            domain_binding_host: None,
            verify_store_exists: false,
            idempotency_key: "wh-start-1".into(),
            metadata: Map::new(),
        },
        now,
    ))
    .expect("start");
    let cyc = started.initial_cycle.expect("cyc");

    let old_secret = SecretString::new("wh_secret_v1_old".to_string());
    let new_secret = SecretString::new("wh_secret_v2_rotated".to_string());
    let rotated_keys = vec![new_secret, old_secret.clone()];

    // Signed payload activating mandate using OLD rotated secret within +/-300s
    let body_m = serde_json::to_vec(&json!({
        "event_id": "evt_mandate_act_1",
        "event_type": "mandate.activated",
        "shop_id": shop,
        "mandate_id": mandate.id,
    }))
    .expect("json");
    let sig_m = compute_hmac_sha256_hex(
        old_secret.expose_secret().as_bytes(),
        &[format!("{now_secs}.").as_bytes(), &body_m].concat(),
    )
    .expect("hmac");
    let wh_ctx = webhook_ctx(&shop, "razorpay");

    // Stale timestamp (> 300s old) MUST fail replay window!
    assert!(matches!(
        block_on(PlatformBillingService::handle_webhook(
            &store,
            None,
            None,
            &sink,
            &wh_ctx,
            "razorpay",
            &body_m,
            &sig_m,
            Some(now_secs - 400),
            &rotated_keys,
            now,
        )),
        Err(EngineError::Unauthorized(_))
    ));

    // Fresh webhook with rotated secret activates PendingAuth mandate!
    let res1 = block_on(PlatformBillingService::handle_webhook(
        &store,
        None,
        None,
        &sink,
        &wh_ctx,
        "razorpay",
        &body_m,
        &sig_m,
        Some(now_secs),
        &rotated_keys,
        now,
    ))
    .expect("webhook mandate activate");
    assert!(!res1.deduplicated_noop);
    let m_after = block_on(PlatformMandateRepository::find_mandate_by_id(&store, &shop, &mandate.id))
        .expect("q")
        .expect("m");
    assert_eq!(m_after.status.as_str(), "ACTIVE");

    // Duplicate webhook -> deduplicated_noop = true
    let res_dup = block_on(PlatformBillingService::handle_webhook(
        &store,
        None,
        None,
        &sink,
        &wh_ctx,
        "razorpay",
        &body_m,
        &sig_m,
        Some(now_secs),
        &rotated_keys,
        now + 5,
    ))
    .expect("dup");
    assert!(res_dup.deduplicated_noop);

    // Race simulation via RaceSqlStore::arm_race_once on cycle.paid webhook!
    let body_c = serde_json::to_vec(&json!({
        "event_id": "evt_cycle_paid_1",
        "event_type": "cycle.paid",
        "shop_id": shop,
        "subscription_id": started.subscription.id,
        "cycle_id": cyc.id,
        "provider_payment_ref": "pay_wh_99",
    }))
    .expect("json");
    let sig_c = compute_hmac_sha256_hex(
        old_secret.expose_secret().as_bytes(),
        &[format!("{now_secs}.").as_bytes(), &body_c].concat(),
    )
    .expect("hmac");
    store.arm_race_once(SqlStmt::new(
        "INSERT INTO platform_webhook_events (id, provider_id, external_event_id_hash, event_kind, shop_id, cycle_id, processed_at_ms) VALUES ('race1', 'razorpay', 'pre_raced', 'cycle.paid', ?, ?, ?)",
        vec![(&shop).into(), (&cyc.id).into(), now.into()],
    ));
    let res_c = block_on(PlatformBillingService::handle_webhook(
        &store,
        None,
        None,
        &sink,
        &wh_ctx,
        "razorpay",
        &body_c,
        &sig_c,
        Some(now_secs),
        &rotated_keys,
        now + 10,
    ))
    .expect("cycle paid webhook survives benign race setup");
    assert!(!res_c.deduplicated_noop);
    let cyc_after = block_on(PlatformCycleRepository::find_cycle_by_id(&store, &shop, &cyc.id))
        .expect("q")
        .expect("cyc");
    assert_eq!(cyc_after.status.as_str(), "PAID");
    let sub_after = block_on(PlatformSubscriptionRepository::find_subscription_by_shop(&store, &shop))
        .expect("q")
        .expect("sub");
    assert_eq!(sub_after.state, PlatformSubscriptionState::Active);
}
