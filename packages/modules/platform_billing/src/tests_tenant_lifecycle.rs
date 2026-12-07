//! Real SQLite + Store Sync TDD tests for Tenant Subscription Lifecycle, Checkout Confirmation,
//! Cross-Cadence Proration (`MONTH <-> YEAR`), Strict Downgrade Guard, Overrides, Unhalt & Clone Shield.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreatePlatformPlanInput, StartTenantSubscriptionInput, SwitchTenantPlanInput,
    UpdateEntitlementOverridesInput,
};
use crate::models::{
    PlatformCryptoKeys, PlatformSubscriptionState,
};
use crate::repository_wallets::PlatformWalletRepository;
use crate::service::PlatformBillingService;
use crate::test_sqlite::{bootstrap_all, founder_ctx, owner_ctx};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    CurrencyCode, EngineError, Paise, SecretString, ShopId, SubscriptionState,
};
use storeos_mod_common::{billing_math::DAY_MS, BillingInterval};

fn test_keys() -> PlatformCryptoKeys {
    PlatformCryptoKeys {
        master_seal_key: SecretString::new("0123456789abcdef0123456789abcdef".to_string()),
        hmac_index_key: SecretString::new("fedcba9876543210fedcba9876543210".to_string()),
    }
}

fn dyn_plan_input(key: &str, price_minor: i64, interval: BillingInterval, max_staff: i64) -> CreatePlatformPlanInput {
    CreatePlatformPlanInput {
        plan_key: key.to_string(),
        display_name: format!("Plan {key}"),
        description: None,
        sort_order: Some(1),
        is_active: Some(true),
        is_public: Some(true),
        is_legacy_only: Some(false),
        billing_interval: interval,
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
        price_minor: Paise(price_minor),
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
        max_staff: Some(max_staff),
        max_products: Some(-1),
        max_locations: Some(2),
        max_custom_domains: Some(1),
        max_webhooks: Some(5),
        b2_storage_quota_bytes: None,
        max_single_video_bytes: None,
        d1_storage_quota_bytes: None,
        d1_monthly_writes_limit: None,
        ai_monthly_builds_limit: Some(50),
        ai_monthly_tokens_limit: None,
        api_rpm_limit: Some(120),
        api_monthly_requests_limit: None,
        emails_monthly_limit: None,
        feature_flags: BTreeMap::new(),
        custom_quotas: BTreeMap::new(),
        overage_rates: BTreeMap::new(),
        metadata: Map::new(),
    }
}

#[test]
fn tenant_lifecycle_cross_cadence_downgrade_unhalt_and_clone_shield_work() {
    let now = 1_778_000_000_000_i64;
    let (store, sink) = bootstrap_all(now);
    let shop = ShopId::new();
    let founder = founder_ctx(&shop);
    let owner = owner_ctx(&shop, SubscriptionState::Trial);
    let keys = test_keys();

    // Seed real row in `stores` to verify cross-module subscription_state sync!
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO stores (id, name, slug, subscription_state, version, created_at_ms, updated_at_ms)
         VALUES (?, 'Demo Store', 'demo-store', 'TRIAL', 1, ?, ?)",
        vec![(&shop).into(), now.into(), now.into()],
    )]))
    .expect("seed store");

    let _growth = block_on(PlatformBillingService::create_plan(
        &store,
        &sink,
        &founder,
        dyn_plan_input("growth_dyn", 100_000, BillingInterval::Month, 5),
        now,
    ))
    .expect("growth");

    let _annual = block_on(PlatformBillingService::create_plan(
        &store,
        &sink,
        &founder,
        dyn_plan_input("annual_dyn", 1_200_000, BillingInterval::Year, 20),
        now,
    ))
    .expect("annual");

    let _tiny = block_on(PlatformBillingService::create_plan(
        &store,
        &sink,
        &founder,
        dyn_plan_input("tiny_dyn", 0, BillingInterval::Month, 1),
        now,
    ))
    .expect("tiny");

    // 1. Start subscription -> Incomplete with portal_client_secret + initial TAX_INVOICE
    let started = block_on(PlatformBillingService::start_tenant_subscription(
        &store,
        Some(&store),
        &sink,
        &owner,
        &keys,
        StartTenantSubscriptionInput {
            shop_id: shop.clone(),
            plan_key: "growth_dyn".to_string(),
            plan_version: None,
            currency_code: None,
            override_contracted_price_minor: None,
            is_grandfathered: None,
            mandate_id: None,
            coupon_code: None,
            gst_treatment: None,
            buyer_country_code: Some("IN".to_string()),
            buyer_state_code: Some("27".to_string()),
            buyer_gstin: None,
            b2b_net_terms_days: None,
            timezone: None,
            timezone_offset_secs: None,
            anchor_day_policy: None,
            custom_anchor_day: None,
            follow_calendar_months: None,
            domain_binding_host: Some("demo-store.storeos.in".to_string()),
            verify_store_exists: true,
            idempotency_key: "start-01".to_string(),
            metadata: Map::new(),
        },
        now,
    ))
    .expect("start sub");
    assert_eq!(started.subscription.state, PlatformSubscriptionState::Incomplete);
    let secret = started.portal_client_secret.expect("portal secret");
    let inv = started.initial_invoice.expect("initial gst invoice");
    assert_eq!(inv.total_minor, Paise(118_000));

    // Confirm checkout -> Active + syncs `stores.subscription_state = 'ACTIVE'`
    let active_sub = block_on(PlatformBillingService::confirm_initial_checkout(
        &store,
        Some(&store),
        &sink,
        &owner,
        &keys,
        &shop,
        Some(&secret),
        "pay_rzp_init_1",
        now + 1_000,
    ))
    .expect("confirm checkout");
    assert_eq!(active_sub.state, PlatformSubscriptionState::Active);
    let store_row = block_on(store.query_one_opt(
        "SELECT subscription_state FROM stores WHERE id = ?",
        vec![(&shop).into()],
    ))
    .expect("q")
    .expect("store row");
    assert_eq!(
        store_row.get("subscription_state").and_then(|v| v.as_str()),
        Some("ACTIVE")
    );

    // 2. Downgrade guard: tenant has 3 staff used -> switching to tiny_dyn (max_staff=1) must FAIL
    block_on(store.exec_batch_atomic(vec![PlatformWalletRepository::upsert_usage_period_stmt(
        &shop,
        "TOTAL",
        "max_staff",
        3,
        0,
        now + 2_000,
    )]))
    .expect("seed usage");

    let dg_err = block_on(PlatformBillingService::switch_tenant_plan(
        &store,
        Some(&store),
        &sink,
        &owner,
        SwitchTenantPlanInput {
            shop_id: shop.clone(),
            expected_version: active_sub.version,
            target_plan_key: "tiny_dyn".to_string(),
            target_plan_version: None,
            override_price_minor: None,
            switch_at_ms: now + 15 * DAY_MS,
            allow_over_limit_downgrade: false,
            immediate_charge_settled: true,
            payment_ref: None,
        },
        now + 15 * DAY_MS,
    ));
    assert!(matches!(
        dg_err,
        Err(EngineError::Validation { code: "DOWNGRADE_QUOTA_EXCEEDED", .. })
    ));

    // 3. Cross-cadence switch MONTH -> YEAR midway (~₹500 unused credit vs ₹12,000)
    let mid = active_sub.current_period_start_ms
        + (active_sub.current_period_end_ms - active_sub.current_period_start_ms) / 2;
    let est = block_on(PlatformBillingService::preview_plan_switch_estimate(
        &store,
        &owner,
        &shop,
        "annual_dyn",
        None,
        mid,
    ))
    .expect("estimate");
    assert!(est.cross_cadence_reset);
    assert!(est.unused_old_credit_minor.0 >= 49_900 && est.unused_old_credit_minor.0 <= 50_100);
    assert_eq!(est.new_charge_before_credit_minor, Paise(1_200_000));

    let (switched_sub, _sw_cycle) = block_on(PlatformBillingService::switch_tenant_plan(
        &store,
        Some(&store),
        &sink,
        &owner,
        SwitchTenantPlanInput {
            shop_id: shop.clone(),
            expected_version: active_sub.version,
            target_plan_key: "annual_dyn".to_string(),
            target_plan_version: None,
            override_price_minor: None,
            switch_at_ms: mid,
            allow_over_limit_downgrade: false,
            immediate_charge_settled: true,
            payment_ref: Some("pay_upgrade_yr".to_string()),
        },
        mid,
    ))
    .expect("switch annual");
    assert_eq!(switched_sub.plan_key, "annual_dyn");
    assert_eq!(switched_sub.billing_interval, BillingInterval::Year);

    // 4. Overrides
    let ov = block_on(PlatformBillingService::update_entitlement_overrides(
        &store,
        &sink,
        &founder,
        UpdateEntitlementOverridesInput {
            shop_id: shop.clone(),
            extra_staff: Some(10),
            allow_overage_from_wallet: Some(true),
            flex_overage_enabled: Some(true),
            flex_overage_cap_minor: Some(Paise(50_000)),
            ..Default::default()
        },
        mid + 100,
    ))
    .expect("overrides");
    assert_eq!(ov.extra_staff, 10);

    // 5. Clone shield + Unhalt
    let cloned = block_on(PlatformBillingService::on_store_domain_changed(
        &store,
        Some(&store),
        &sink,
        &owner,
        &keys,
        &shop,
        "evil-clone.example.com",
        mid + 200,
    ))
    .expect("clone shield triggers");
    assert_eq!(cloned.state, PlatformSubscriptionState::Halted);
    assert_eq!(cloned.halt_reason.as_deref(), Some("CLONE_DOMAIN_MISMATCH"));

    let unhalted = block_on(PlatformBillingService::unhalt_tenant(
        &store,
        Some(&store),
        &sink,
        &founder,
        &shop,
        cloned.version,
        "Verified legitimate domain transfer",
        None,
        mid + 300,
    ))
    .expect("unhalt settled sub");
    assert_eq!(unhalted.state, PlatformSubscriptionState::Active);
}
