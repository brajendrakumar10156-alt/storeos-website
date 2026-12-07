//! Real SQLite TDD tests for Prepaid Usage Wallet (taxed once at top-up), Included Quotas,
//! Decoupled Wallet vs Postpaid Flex Cap, Idempotent Metering, TZ Rollover & Halted Enforcement.
#![allow(clippy::expect_used)]

use crate::inputs::{
    ConsumeQuotaInput, CreatePlatformPlanInput, StartTenantSubscriptionInput, TopupUsageWalletInput,
    UpdateEntitlementOverridesInput,
};
use crate::models::{
    PlatformCryptoKeys, PlatformSubscriptionState, ResourceOverageRateSpec,
};
use crate::models_ops::QuotaDecision;
use crate::service::PlatformBillingService;
use crate::test_sqlite::{bootstrap_all, founder_ctx, owner_ctx};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::BTreeMap;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{
    CurrencyCode, EngineError, Paise, SecretString, ShopId, SubscriptionState,
};
use storeos_mod_common::BillingInterval;

fn test_keys() -> PlatformCryptoKeys {
    PlatformCryptoKeys {
        master_seal_key: SecretString::new("0123456789abcdef0123456789abcdef".to_string()),
        hmac_index_key: SecretString::new("fedcba9876543210fedcba9876543210".to_string()),
    }
}

#[test]
fn prepaid_wallet_taxed_once_decoupled_from_flex_and_quota_metering_work() {
    let now = 1_778_000_000_000_i64;
    let (store, sink) = bootstrap_all(now);
    let shop = ShopId::new();
    let founder = founder_ctx(&shop);
    let owner = owner_ctx(&shop, SubscriptionState::Active);
    let keys = test_keys();

    // Free base plan with 2 AI monthly builds included, overage ₹10/build (`1_000` paise), api_rpm = 2
    let mut overages = BTreeMap::new();
    overages.insert(
        "ai_monthly_builds".to_string(),
        ResourceOverageRateSpec {
            block_units: 1,
            default_minor_per_block: 1_000,
            per_currency_minor: BTreeMap::new(),
        },
    );
    let _plan = block_on(PlatformBillingService::create_plan(
        &store,
        &sink,
        &founder,
        CreatePlatformPlanInput {
            plan_key: "builder_flex".to_string(),
            display_name: "Builder Flex".to_string(),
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
            price_minor: Paise::ZERO,
            prices: BTreeMap::new(),
            sac_code: Some("998314".to_string()),
            gst_rate_bps: Some(1800),
            tax_inclusive: Some(true),
            platform_fee_mode: None,
            platform_fee_bps: Some(0),
            platform_fee_flat_minor: None,
            platform_fee_min_minor: None,
            platform_fee_max_minor: None,
            platform_fee_tiers: Vec::new(),
            max_staff: Some(2),
            max_products: Some(100),
            max_locations: Some(1),
            max_custom_domains: Some(0),
            max_webhooks: Some(2),
            b2_storage_quota_bytes: None,
            max_single_video_bytes: None,
            d1_storage_quota_bytes: None,
            d1_monthly_writes_limit: None,
            ai_monthly_builds_limit: Some(2),
            ai_monthly_tokens_limit: None,
            api_rpm_limit: Some(2),
            api_monthly_requests_limit: None,
            emails_monthly_limit: None,
            feature_flags: BTreeMap::new(),
            custom_quotas: BTreeMap::new(),
            overage_rates: overages,
            metadata: Map::new(),
        },
        now,
    ))
    .expect("plan");

    let started = block_on(PlatformBillingService::start_tenant_subscription(
        &store,
        None,
        &sink,
        &owner,
        &keys,
        StartTenantSubscriptionInput {
            shop_id: shop.clone(),
            plan_key: "builder_flex".to_string(),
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
            domain_binding_host: None,
            verify_store_exists: false,
            idempotency_key: "sub-flex-0".to_string(),
            metadata: Map::new(),
        },
        now,
    ))
    .expect("start");
    assert_eq!(started.subscription.state, PlatformSubscriptionState::Active);

    // 1. Top up wallet ₹23.60 tax-inclusive -> credits exact net ₹20.00 (2_000 paise) & 1 GST invoice!
    let (w1, inv1) = block_on(PlatformBillingService::topup_usage_wallet(
        &store,
        &sink,
        &owner,
        TopupUsageWalletInput {
            shop_id: shop.clone(),
            amount_minor: Paise(2_360),
            currency_code: CurrencyCode::INR,
            tax_inclusive: Some(true),
            idempotency_key: "topup-1".to_string(),
            payment_ref: Some("pay_topup_1".to_string()),
            note: Some("AI credits pack".to_string()),
        },
        now + 10,
    ))
    .expect("topup");
    assert_eq!(w1.balance_minor, Paise(2_000));
    assert_eq!(inv1.total_minor, Paise(2_360));
    assert_eq!(inv1.taxable_minor, Paise(2_000));
    assert!(inv1.wallet_entry_id.is_some());

    // Idempotent top-up replay does not double-credit
    let (w_replay, _) = block_on(PlatformBillingService::topup_usage_wallet(
        &store,
        &sink,
        &owner,
        TopupUsageWalletInput {
            shop_id: shop.clone(),
            amount_minor: Paise(2_360),
            currency_code: CurrencyCode::INR,
            tax_inclusive: Some(true),
            idempotency_key: "topup-1".to_string(),
            payment_ref: Some("pay_topup_1".to_string()),
            note: None,
        },
        now + 11,
    ))
    .expect("topup replay");
    assert_eq!(w_replay.balance_minor, Paise(2_000));

    // 2. Consume 2 included builds -> Allowed
    let d1 = block_on(PlatformBillingService::check_and_consume_quota(
        &store,
        &sink,
        &owner,
        None,
        ConsumeQuotaInput {
            shop_id: shop.clone(),
            resource_key: "ai_monthly_builds".to_string(),
            units: 2,
            idempotency_key: "q-inc-1".to_string(),
            metadata: Map::new(),
        },
        now + 20,
    ))
    .expect("included");
    assert!(matches!(d1, QuotaDecision::Allowed { remaining: 0, .. }));

    // 3. Even with flex_overage_cap == 0, 2 overage builds MUST consume from Prepaid Wallet!
    let d2 = block_on(PlatformBillingService::check_and_consume_quota(
        &store,
        &sink,
        &owner,
        None,
        ConsumeQuotaInput {
            shop_id: shop.clone(),
            resource_key: "ai_monthly_builds".to_string(),
            units: 2,
            idempotency_key: "q-wal-1".to_string(),
            metadata: Map::new(),
        },
        now + 30,
    ))
    .expect("prepaid wallet");
    assert!(matches!(
        d2,
        QuotaDecision::AllowedFromOverageWallet {
            charged_minor: Paise(2_000),
            remaining_wallet_minor: Paise(0),
            ..
        }
    ));

    // Idempotent replay of q-wal-1 does not double charge
    let d2_rep = block_on(PlatformBillingService::check_and_consume_quota(
        &store,
        &sink,
        &owner,
        None,
        ConsumeQuotaInput {
            shop_id: shop.clone(),
            resource_key: "ai_monthly_builds".to_string(),
            units: 2,
            idempotency_key: "q-wal-1".to_string(),
            metadata: Map::new(),
        },
        now + 31,
    ))
    .expect("wallet replay");
    assert_eq!(d2_rep, d2);

    // 4. Enable flex cap of ₹10.00 (`1_000` paise): next 1 build succeeds on POSTPAID_FLEX, 2nd is DENIED
    let _ = block_on(PlatformBillingService::update_entitlement_overrides(
        &store,
        &sink,
        &founder,
        UpdateEntitlementOverridesInput {
            shop_id: shop.clone(),
            flex_overage_enabled: Some(true),
            flex_overage_cap_minor: Some(Paise(1_000)),
            ..Default::default()
        },
        now + 40,
    ))
    .expect("enable flex");

    let d3 = block_on(PlatformBillingService::check_and_consume_quota(
        &store,
        &sink,
        &owner,
        None,
        ConsumeQuotaInput {
            shop_id: shop.clone(),
            resource_key: "ai_monthly_builds".to_string(),
            units: 1,
            idempotency_key: "q-flex-1".to_string(),
            metadata: Map::new(),
        },
        now + 50,
    ))
    .expect("postpaid flex ok");
    assert!(matches!(
        d3,
        QuotaDecision::AllowedFromOverageWallet {
            charged_minor: Paise(1_000),
            ..
        }
    ));

    let d4 = block_on(PlatformBillingService::check_and_consume_quota(
        &store,
        &sink,
        &owner,
        None,
        ConsumeQuotaInput {
            shop_id: shop.clone(),
            resource_key: "ai_monthly_builds".to_string(),
            units: 1,
            idempotency_key: "q-flex-denied".to_string(),
            metadata: Map::new(),
        },
        now + 60,
    ))
    .expect("flex cap hit returns Denied");
    assert!(matches!(d4, QuotaDecision::Denied { .. }));
    assert!(sink.events_snapshot().iter().any(|e| matches!(
        e,
        DomainEvent::PlatformBilling { .. }
    )));

    // 5. Usage summary shows current period usage & postpaid balance
    let summary = block_on(PlatformBillingService::get_usage_summary(
        &store, &owner, &shop, now + 70,
    ))
    .expect("summary");
    assert_eq!(
        summary.wallet.as_ref().map(|w| w.current_period_overage_minor),
        Some(Paise(1_000))
    );

    // 6. Halted tenant blocked fail-closed
    let _ = block_on(PlatformBillingService::on_store_domain_changed(
        &store,
        None,
        &sink,
        &owner,
        &keys,
        &shop,
        "good.example.in",
        now + 80,
    ))
    .expect("bind");
    let _ = block_on(PlatformBillingService::on_store_domain_changed(
        &store,
        None,
        &sink,
        &owner,
        &keys,
        &shop,
        "hijack.example.in",
        now + 90,
    ))
    .expect("halt");
    let blocked = block_on(PlatformBillingService::check_and_consume_quota(
        &store,
        &sink,
        &owner,
        None,
        ConsumeQuotaInput {
            shop_id: shop.clone(),
            resource_key: "api_rpm".to_string(),
            units: 1,
            idempotency_key: "q-halt".to_string(),
            metadata: Map::new(),
        },
        now + 100,
    ));
    assert!(matches!(blocked, Err(EngineError::Forbidden { .. })));
}
