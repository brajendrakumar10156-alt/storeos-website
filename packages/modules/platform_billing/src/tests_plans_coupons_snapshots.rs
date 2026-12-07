//! Real SQLite + AES-GCM crypto + RBAC TDD tests for Global Controls, 100% Dynamic Plan
//! Versioning, Promotional Coupons & Zero-Plaintext Sealed e-Mandate Vault.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreatePlatformCouponInput, CreatePlatformPlanInput, RegisterPlatformMandateInput,
    UpdatePlatformPlanInput, UpsertGlobalControlsInput,
};
use crate::models::{
    PlatformCouponDiscountKind, PlatformCryptoKeys, PlatformCurrencyPriceEntry,
    PlatformMandateKind, PlatformMandateStatus, ResourceOverageRateSpec,
};
use crate::service::PlatformBillingService;
use crate::test_sqlite::{bootstrap_all, founder_ctx, guest_ctx, owner_ctx};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::DomainEvent;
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

fn free_custom_plan_input(key: &str) -> CreatePlatformPlanInput {
    let mut custom_quotas = BTreeMap::new();
    custom_quotas.insert("live_streams".to_string(), 5);
    let mut feature_flags = BTreeMap::new();
    feature_flags.insert("headless_api".to_string(), true);
    CreatePlatformPlanInput {
        plan_key: key.to_string(),
        display_name: "Community Free".to_string(),
        description: Some("Free tier with unlimited products & custom limits".to_string()),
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
        price_minor: Paise::ZERO,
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
        max_staff: Some(2),
        max_products: Some(-1), // unlimited!
        max_locations: Some(1),
        max_custom_domains: Some(0),
        max_webhooks: Some(2),
        b2_storage_quota_bytes: None,
        max_single_video_bytes: None,
        d1_storage_quota_bytes: None,
        d1_monthly_writes_limit: None,
        ai_monthly_builds_limit: Some(10),
        ai_monthly_tokens_limit: None,
        api_rpm_limit: Some(60),
        api_monthly_requests_limit: None,
        emails_monthly_limit: None,
        feature_flags,
        custom_quotas,
        overage_rates: BTreeMap::new(),
        metadata: Map::new(),
    }
}

#[test]
fn global_controls_rbac_and_dynamic_plan_versioning_work() {
    let now = 1_778_000_000_000_i64;
    let (store, sink) = bootstrap_all(now);
    let shop = ShopId::new();
    let founder = founder_ctx(&shop);
    let owner = owner_ctx(&shop, SubscriptionState::Active);
    let scoped_reader = RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin { user_id: UserId::new() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("scoped")
    .with_platform_permissions(vec!["platform_billing:read".to_string()]);

    // 1. Scoped admin without write cannot update global controls
    let err = block_on(PlatformBillingService::update_global_controls(
        &store,
        &sink,
        &scoped_reader,
        UpsertGlobalControlsInput {
            usd_inr_effective_rate_bps: Some(8700),
            ..Default::default()
        },
        now,
    ));
    assert!(matches!(err, Err(EngineError::Forbidden { .. })));

    // Merchant owner cannot mutate global controls
    assert!(matches!(
        block_on(PlatformBillingService::update_global_controls(
            &store,
            &sink,
            &owner,
            UpsertGlobalControlsInput {
                maintenance_mode: Some(true),
                ..Default::default()
            },
            now,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Founder succeeds + validates RBI lead >= 24h
    assert!(matches!(
        block_on(PlatformBillingService::update_global_controls(
            &store,
            &sink,
            &founder,
            UpsertGlobalControlsInput {
                default_pre_debit_lead_hours: Some(12),
                ..Default::default()
            },
            now,
        )),
        Err(EngineError::Validation { code: "INVALID_RBI_LEAD_HOURS", .. })
    ));
    let ctrl = block_on(PlatformBillingService::update_global_controls(
        &store,
        &sink,
        &founder,
        UpsertGlobalControlsInput {
            usd_inr_effective_rate_bps: Some(8650),
            seller_lut_number: Some(Some("AD270426999999".to_string())),
            seller_lut_valid_from_ms: Some(Some(now - 10_000)),
            seller_lut_valid_until_ms: Some(Some(now + 1_000_000_000)),
            ..Default::default()
        },
        now + 100,
    ))
    .expect("update controls");
    assert_eq!(ctrl.usd_inr_effective_rate_bps, 8650);
    assert_eq!(ctrl.version, 2);

    // 2. Dynamic plan creation & version bumping preserves historical v1
    let free_p = block_on(PlatformBillingService::create_plan(
        &store,
        &sink,
        &founder,
        free_custom_plan_input("community_free"),
        now,
    ))
    .expect("free plan");
    assert_eq!(free_p.plan_version, 1);
    assert_eq!(free_p.price_minor, Paise::ZERO);
    assert_eq!(free_p.max_products, -1);
    assert_eq!(free_p.custom_quotas.get("live_streams").copied(), Some(5));

    let mut paid_in = free_custom_plan_input("velocity_pro");
    paid_in.display_name = "Velocity Pro".to_string();
    paid_in.price_minor = Paise(149_900);
    paid_in.prices.insert(
        "USD".to_string(),
        PlatformCurrencyPriceEntry {
            price_minor: 1_900,
            intro_price_minor: Some(900),
        },
    );
    paid_in.overage_rates.insert(
        "ai_monthly_builds".to_string(),
        ResourceOverageRateSpec {
            block_units: 10,
            default_minor_per_block: 9_900,
            per_currency_minor: BTreeMap::new(),
        },
    );
    let pro_v1 = block_on(PlatformBillingService::create_plan(&store, &sink, &founder, paid_in, now))
        .expect("pro v1");

    // Bump version to v2 at higher price: v1 MUST remain untouched
    let pro_v2 = block_on(PlatformBillingService::update_plan(
        &store,
        &sink,
        &founder,
        UpdatePlatformPlanInput {
            plan_key: "velocity_pro".to_string(),
            bump_version: true,
            price_minor: Some(Paise(179_900)),
            max_staff: Some(25),
            ..Default::default()
        },
        now + 50,
    ))
    .expect("pro v2");
    assert_eq!(pro_v2.plan_version, 2);
    assert_eq!(pro_v2.price_minor, Paise(179_900));
    let fetched_v1 =
        block_on(PlatformBillingService::get_plan_version(&store, &founder, "velocity_pro", 1))
            .expect("get v1")
            .expect("v1 exists");
    assert_eq!(fetched_v1.price_minor, Paise(149_900));
    assert_eq!(pro_v1.id, fetched_v1.id);

    // Optional preset seeding is a no-op since custom plans already exist
    let seeded = block_on(PlatformBillingService::seed_optional_presets_if_empty(
        &store, &sink, &founder, now,
    ))
    .expect("seed noop");
    assert_eq!(seeded.len(), 0);
}

#[test]
fn coupons_and_sealed_emandate_vault_encrypt_and_unseal_cleanly() {
    let now = 1_778_000_000_000_i64;
    let (store, sink) = bootstrap_all(now);
    let shop = ShopId::new();
    let other_shop = ShopId::new();
    let founder = founder_ctx(&shop);
    let owner = owner_ctx(&shop, SubscriptionState::Halted);
    let guest = guest_ctx(&shop);
    let keys = test_keys();

    // Coupon creation + validation
    let coupon = block_on(PlatformBillingService::create_coupon(
        &store,
        &sink,
        &founder,
        CreatePlatformCouponInput {
            code: "launch50".to_string(),
            discount_kind: PlatformCouponDiscountKind::PercentBps,
            value: 5_000, // 50%
            currency_code: None,
            max_discount_minor: Some(Paise(30_000)),
            duration_cycles: Some(3),
            stack_with_intro: false,
            max_redemptions: Some(100),
            eligible_plan_keys: vec!["velocity_pro".to_string()],
            partner_id: None,
            valid_from_ms: Some(now - 1_000),
            valid_until_ms: Some(now + 100_000_000),
        },
        now,
    ))
    .expect("coupon");
    assert_eq!(coupon.code, "LAUNCH50");

    // Storefront guest is strictly blocked from mandate registration
    assert!(matches!(
        block_on(PlatformBillingService::register_mandate(
            &store,
            &sink,
            &guest,
            &keys,
            RegisterPlatformMandateInput {
                shop_id: shop.clone(),
                provider_id: "razorpay".to_string(),
                mandate_kind: PlatformMandateKind::UpiAutopay,
                raw_mandate_ref: "tok_ref_123".to_string(),
                raw_mandate_token: "raw_secret_upi_token_999".to_string(),
                raw_provider_customer_id: Some("cust_rzp_01".to_string()),
                masked_instrument: "founder@okaxis".to_string(),
                currency_code: CurrencyCode::INR,
                max_amount_minor: Paise(1_500_000),
                valid_until_ms: None,
                activate_immediately: false,
                metadata: Map::new(),
            },
            now,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Even Halted merchant owner can register a PendingAuth mandate via self-serve recovery!
    let mandate = block_on(PlatformBillingService::register_mandate(
        &store,
        &sink,
        &owner,
        &keys,
        RegisterPlatformMandateInput {
            shop_id: shop.clone(),
            provider_id: "razorpay".to_string(),
            mandate_kind: PlatformMandateKind::UpiAutopay,
            raw_mandate_ref: "tok_ref_123".to_string(),
            raw_mandate_token: "raw_secret_upi_token_999".to_string(),
            raw_provider_customer_id: Some("cust_rzp_01".to_string()),
            masked_instrument: "founder@okaxis".to_string(),
            currency_code: CurrencyCode::INR,
            max_amount_minor: Paise(1_500_000),
            valid_until_ms: None,
            activate_immediately: false,
            metadata: Map::new(),
        },
        now,
    ))
    .expect("halted owner registers recovery mandate");
    assert_eq!(mandate.status, PlatformMandateStatus::PendingAuth);

    // Raw secret MUST NOT exist anywhere in DB row plaintext
    let raw_row = block_on(store.query_one_opt(
        "SELECT provider_mandate_token_sealed, provider_mandate_ref_hmac FROM platform_mandates WHERE id = ?",
        vec![(&mandate.id).into()],
    ))
    .expect("query")
    .expect("row");
    let sealed_str = raw_row
        .get("provider_mandate_token_sealed")
        .and_then(|v| v.as_str())
        .expect("sealed string");
    assert!(!sealed_str.contains("raw_secret_upi_token_999"));
    assert_ne!(
        raw_row.get("provider_mandate_ref_hmac").and_then(|v| v.as_str()),
        Some("tok_ref_123")
    );

    // Founder activates mandate & unseals token cleanly; cross-tenant unseal fails
    let active = block_on(PlatformBillingService::activate_mandate(
        &store,
        &sink,
        &founder,
        &shop,
        &mandate.id,
        1,
        now + 10,
    ))
    .expect("activate");
    assert_eq!(active.status, PlatformMandateStatus::Active);

    let unsealed = block_on(PlatformBillingService::unseal_mandate_token(
        &store, &shop, &mandate.id, &keys,
    ))
    .expect("unseal");
    assert_eq!(unsealed.expose_secret(), "raw_secret_upi_token_999");
    assert!(block_on(PlatformBillingService::unseal_mandate_token(
        &store, &other_shop, &mandate.id, &keys
    ))
    .is_err());

    // Revoke mandate emits PlatformBillingEvent::MandateRevoked & locks state
    let revoked = block_on(PlatformBillingService::revoke_mandate(
        &store,
        &sink,
        &owner,
        &mandate.id,
        active.version,
        Some("switched bank".to_string()),
        now + 20,
    ))
    .expect("revoke");
    assert_eq!(revoked.status, PlatformMandateStatus::Revoked);
    assert!(sink.events_snapshot().iter().any(|e| matches!(
        e,
        DomainEvent::PlatformBilling { .. }
    )));
}
