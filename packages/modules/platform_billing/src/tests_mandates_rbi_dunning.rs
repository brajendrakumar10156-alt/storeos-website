//! Real SQLite TDD tests for RBI >=24h Pre-Debit Shield, Rs 15,000 AFA Fallback,
//! Dunning & `no_dunning_followup`, B2B Net Terms, Orphan Auto-Cancel & Unpaid-First Credit Notes.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreatePlatformPlanInput, IssueCreditNoteInput, RecordRenewalOutcomeInput,
    RegisterPlatformMandateInput, StartTenantSubscriptionInput, UpdateEntitlementOverridesInput,
};
use crate::models::{
    PlatformCryptoKeys, PlatformMandateKind, PlatformSubscriptionState,
};
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service::PlatformBillingService;
use crate::test_sqlite::{bootstrap_all, founder_ctx, owner_ctx};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    CurrencyCode, EngineError, Paise, SecretString, ShopId, SubscriptionState,
};
use storeos_mod_common::billing_math::{DAY_MS, HOUR_MS};
use storeos_mod_common::BillingInterval;

fn test_keys() -> PlatformCryptoKeys {
    PlatformCryptoKeys {
        master_seal_key: SecretString::new("0123456789abcdef0123456789abcdef".to_string()),
        hmac_index_key: SecretString::new("fedcba9876543210fedcba9876543210".to_string()),
    }
}

fn rbi_plan_input(key: &str, price_minor: i64, trial_days: u32) -> CreatePlatformPlanInput {
    CreatePlatformPlanInput {
        plan_key: key.to_string(),
        display_name: format!("RBI {key}"),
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
        trial_days: Some(trial_days),
        trial_requires_mandate: false,
        intro_price_minor: None,
        intro_cycles: None,
        grace_period_days: Some(2),
        max_dunning_attempts: Some(2),
        require_rbi_pre_debit: Some(true),
        pre_debit_lead_hours: Some(26),
        auto_debit_afa_limit_minor: Some(Paise(1_500_000)),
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
        max_staff: Some(5),
        max_products: Some(100),
        max_locations: Some(2),
        max_custom_domains: Some(1),
        max_webhooks: Some(5),
        b2_storage_quota_bytes: None,
        max_single_video_bytes: None,
        d1_storage_quota_bytes: None,
        d1_monthly_writes_limit: None,
        ai_monthly_builds_limit: Some(10),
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
fn rbi_24h_predebit_shield_afa_fallback_dunning_and_orphan_cancel_work() {
    let now = 1_778_000_000_000_i64;
    let (store, sink) = bootstrap_all(now);
    let shop1 = ShopId::new();
    let shop_orphan = ShopId::new();
    let shop_afa = ShopId::new();
    let founder = founder_ctx(&shop1);
    let keys = test_keys();

    for sid in [&shop1, &shop_afa] {
        block_on(store.exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO stores (id, name, slug, subscription_state, version, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, 'TRIAL', 1, ?, ?)",
            vec![sid.into(), sid.to_string().into(), sid.to_string().into(), now.into(), now.into()],
        )]))
        .expect("store seed");
    }

    // Plan 1: ₹999/mo (under ₹15k AFA) with 7d trial
    let _p1 = block_on(PlatformBillingService::create_plan(
        &store, &sink, &founder, rbi_plan_input("rbi_std", 99_900, 7), now,
    ))
    .expect("p1");
    // Plan 2: ₹16,000/mo (above ₹15k RBI AFA cap -> forces CIT checkout fallback!)
    let _p2 = block_on(PlatformBillingService::create_plan(
        &store, &sink, &founder, rbi_plan_input("rbi_high", 1_600_000, 7), now,
    ))
    .expect("p2");

    // Register & activate UPI mandate for shop1 and shop_afa
    let m1 = block_on(PlatformBillingService::register_mandate(
        &store,
        &sink,
        &founder,
        &keys,
        RegisterPlatformMandateInput {
            shop_id: shop1.clone(),
            provider_id: "razorpay".to_string(),
            mandate_kind: PlatformMandateKind::UpiAutopay,
            raw_mandate_ref: "mref_1".to_string(),
            raw_mandate_token: "mtok_1".to_string(),
            raw_provider_customer_id: None,
            masked_instrument: "s1@okaxis".to_string(),
            currency_code: CurrencyCode::INR,
            max_amount_minor: Paise(2_000_000),
            valid_until_ms: None,
            activate_immediately: true,
            metadata: Map::new(),
        },
        now,
    ))
    .expect("m1");

    let founder_afa = founder_ctx(&shop_afa);
    let m_afa = block_on(PlatformBillingService::register_mandate(
        &store,
        &sink,
        &founder_afa,
        &keys,
        RegisterPlatformMandateInput {
            shop_id: shop_afa.clone(),
            provider_id: "razorpay".to_string(),
            mandate_kind: PlatformMandateKind::UpiAutopay,
            raw_mandate_ref: "mref_afa".to_string(),
            raw_mandate_token: "mtok_afa".to_string(),
            raw_provider_customer_id: None,
            masked_instrument: "safa@okaxis".to_string(),
            currency_code: CurrencyCode::INR,
            max_amount_minor: Paise(2_500_000),
            valid_until_ms: None,
            activate_immediately: true,
            metadata: Map::new(),
        },
        now,
    ))
    .expect("mafa");

    let owner1 = owner_ctx(&shop1, SubscriptionState::Trial);
    let _s1 = block_on(PlatformBillingService::start_tenant_subscription(
        &store, Some(&store), &sink, &owner1, &keys,
        StartTenantSubscriptionInput {
            shop_id: shop1.clone(), plan_key: "rbi_std".into(), plan_version: None, currency_code: None,
            override_contracted_price_minor: None, is_grandfathered: None, mandate_id: Some(m1.id.clone()),
            coupon_code: None, gst_treatment: None, buyer_country_code: Some("IN".into()),
            buyer_state_code: Some("27".into()), buyer_gstin: None, b2b_net_terms_days: None,
            timezone: None, timezone_offset_secs: None, anchor_day_policy: None, custom_anchor_day: None,
            follow_calendar_months: None, domain_binding_host: None, verify_store_exists: true,
            idempotency_key: "s1".into(), metadata: Map::new(),
        },
        now,
    ))
    .expect("start s1");

    let owner_afa = owner_ctx(&shop_afa, SubscriptionState::Trial);
    let _s_afa = block_on(PlatformBillingService::start_tenant_subscription(
        &store, Some(&store), &sink, &owner_afa, &keys,
        StartTenantSubscriptionInput {
            shop_id: shop_afa.clone(), plan_key: "rbi_high".into(), plan_version: None, currency_code: None,
            override_contracted_price_minor: None, is_grandfathered: None, mandate_id: Some(m_afa.id.clone()),
            coupon_code: None, gst_treatment: None, buyer_country_code: Some("IN".into()),
            buyer_state_code: Some("27".into()), buyer_gstin: None, b2b_net_terms_days: None,
            timezone: None, timezone_offset_secs: None, anchor_day_policy: None, custom_anchor_day: None,
            follow_calendar_months: None, domain_binding_host: None, verify_store_exists: true,
            idempotency_key: "s_afa".into(), metadata: Map::new(),
        },
        now,
    ))
    .expect("start s_afa");

    // Orphan shop WITHOUT row in `stores` (simulates deleted/dropped store D1 pool)
    let founder_orphan = founder_ctx(&shop_orphan);
    let _s_orph = block_on(PlatformBillingService::start_tenant_subscription(
        &store, None, &sink, &founder_orphan, &keys,
        StartTenantSubscriptionInput {
            shop_id: shop_orphan.clone(), plan_key: "rbi_std".into(), plan_version: None, currency_code: None,
            override_contracted_price_minor: None, is_grandfathered: None, mandate_id: None,
            coupon_code: None, gst_treatment: None, buyer_country_code: Some("IN".into()),
            buyer_state_code: Some("27".into()), buyer_gstin: None, b2b_net_terms_days: None,
            timezone: None, timezone_offset_secs: None, anchor_day_policy: None, custom_anchor_day: None,
            follow_calendar_months: None, domain_binding_host: None, verify_store_exists: false,
            idempotency_key: "s_orph".into(), metadata: Map::new(),
        },
        now,
    ))
    .expect("start orphan");

    // Pre-debit notice window (at +6 days - 2h): notifies RBI >= 24h!
    let pre_debit_ts = now + 7 * DAY_MS - 26 * HOUR_MS + 1_000;
    let sw1 = block_on(PlatformBillingService::run_billing_sweep(
        &store, Some(&store), None, &sink, &founder, pre_debit_ts,
    ))
    .expect("pre debit sweep");
    assert_eq!(sw1.orphaned_canceled, 1);
    assert_eq!(sw1.pre_debit_notified, 2);

    // Try charging at +12h after pre-debit -> SHIELDED (0 MIT charges before 24h!)
    let too_early = pre_debit_ts + 12 * HOUR_MS;
    let sw_early = block_on(PlatformBillingService::run_billing_sweep(
        &store, Some(&store), None, &sink, &founder, too_early,
    ))
    .expect("early sweep");
    assert_eq!(sw_early.mit_charged, 0);

    // At 7 days + 1h (> 24h after pre-debit): shop_afa falls back to CIT; shop1 charges MIT!
    let due_ts = now + 7 * DAY_MS + HOUR_MS;
    let sw2 = block_on(PlatformBillingService::run_billing_sweep(
        &store, Some(&store), None, &sink, &founder, due_ts,
    ))
    .expect("due sweep");
    assert_eq!(sw2.cit_fallback, 1);
    assert_eq!(sw2.mit_charged, 1);

    let orph_sub = block_on(PlatformSubscriptionRepository::find_subscription_by_shop(&store, &shop_orphan))
        .expect("q")
        .expect("sub");
    assert_eq!(orph_sub.state, PlatformSubscriptionState::Canceled);

    // Record failed charge for shop1 -> enters PastDueGrace -> fails again -> Halted!
    let sub1 = block_on(PlatformSubscriptionRepository::find_subscription_by_shop(&store, &shop1))
        .expect("q")
        .expect("s1");
    let cyc1 = block_on(PlatformCycleRepository::find_latest_cycle_for_sub(&store, &shop1, &sub1.id))
        .expect("q")
        .expect("cyc1");
    let (s1_grace, c1_retry) = block_on(PlatformBillingService::record_renewal_outcome(
        &store,
        Some(&store),
        &sink,
        &founder,
        &shop1,
        RecordRenewalOutcomeInput {
            cycle_id: cyc1.id.clone(),
            expected_subscription_version: sub1.version,
            expected_cycle_version: cyc1.version,
            charge_succeeded: false,
            amount_paid_minor: None,
            provider_payment_ref: None,
            failure_code: Some("INSUFFICIENT_FUNDS".into()),
        },
        due_ts + 100,
    ))
    .expect("fail 1");
    assert_eq!(s1_grace.state, PlatformSubscriptionState::PastDueGrace);

    let (s1_halted, _) = block_on(PlatformBillingService::record_renewal_outcome(
        &store,
        Some(&store),
        &sink,
        &founder,
        &shop1,
        RecordRenewalOutcomeInput {
            cycle_id: c1_retry.id.clone(),
            expected_subscription_version: s1_grace.version,
            expected_cycle_version: c1_retry.version,
            charge_succeeded: false,
            amount_paid_minor: None,
            provider_payment_ref: None,
            failure_code: Some("INSUFFICIENT_FUNDS".into()),
        },
        due_ts + 200,
    ))
    .expect("fail 2 -> halt");
    assert_eq!(s1_halted.state, PlatformSubscriptionState::Halted);

    // Check `no_dunning_followup` skips grace on 1st failure
    let _ = block_on(PlatformBillingService::update_entitlement_overrides(
        &store,
        &sink,
        &founder,
        UpdateEntitlementOverridesInput {
            shop_id: shop_afa.clone(),
            no_dunning_followup: Some(true),
            ..Default::default()
        },
        due_ts + 300,
    ))
    .expect("no dunning");
    let sub_a = block_on(PlatformSubscriptionRepository::find_subscription_by_shop(&store, &shop_afa))
        .expect("q")
        .expect("s_afa");
    let cyc_a = block_on(PlatformCycleRepository::find_latest_cycle_for_sub(&store, &shop_afa, &sub_a.id))
        .expect("q")
        .expect("c_afa");
    let (s_a_halted, _) = block_on(PlatformBillingService::record_renewal_outcome(
        &store,
        Some(&store),
        &sink,
        &founder,
        &shop_afa,
        RecordRenewalOutcomeInput {
            cycle_id: cyc_a.id,
            expected_subscription_version: sub_a.version,
            expected_cycle_version: cyc_a.version,
            charge_succeeded: false,
            amount_paid_minor: None,
            provider_payment_ref: None,
            failure_code: Some("CIT_EXPIRED".into()),
        },
        due_ts + 400,
    ))
    .expect("instant halt on no_dunning");
    assert_eq!(s_a_halted.state, PlatformSubscriptionState::Halted);
}

#[test]
fn unpaid_first_credit_note_reduces_outstanding_before_credit_balance() {
    let now = 1_778_000_000_000_i64;
    let (store, sink) = bootstrap_all(now);
    let shop = ShopId::new();
    let founder = founder_ctx(&shop);
    let keys = test_keys();

    let _p = block_on(PlatformBillingService::create_plan(
        &store, &sink, &founder, rbi_plan_input("b2b_pro", 100_000, 0), now,
    ))
    .expect("plan");

    // Admin issues B2B Net-15 invoice (₹1,000 + 18% GST = ₹1,180 UNPAID outstanding!)
    let started = block_on(PlatformBillingService::start_tenant_subscription(
        &store,
        None,
        &sink,
        &founder,
        &keys,
        StartTenantSubscriptionInput {
            shop_id: shop.clone(),
            plan_key: "b2b_pro".into(),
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
            b2b_net_terms_days: Some(15),
            timezone: None,
            timezone_offset_secs: None,
            anchor_day_policy: None,
            custom_anchor_day: None,
            follow_calendar_months: None,
            domain_binding_host: None,
            verify_store_exists: false,
            idempotency_key: "b2b-init".into(),
            metadata: Map::new(),
        },
        now,
    ))
    .expect("b2b sub");
    let inv = started.initial_invoice.expect("inv");
    assert_eq!(inv.outstanding_minor, Paise(118_000));

    // Issue partial ₹400 taxable credit note (₹472 with GST) on UNPAID invoice:
    // MUST reduce `outstanding_minor` to ₹708 (70_800), with `credit_balance_minor = 0`!
    let cn = block_on(PlatformBillingService::issue_credit_note(
        &store,
        &sink,
        &founder,
        IssueCreditNoteInput {
            shop_id: shop.clone(),
            original_invoice_id: inv.id.clone(),
            adjustment_kind: "DISCOUNT".to_string(),
            taxable_credit_minor: Paise(40_000),
            reason: "SLA adjustment".to_string(),
            refund_mode: Some("CREDIT_BALANCE".to_string()),
            provider_refund_ref: None,
        },
        now + 50,
    ))
    .expect("cn");
    assert_eq!(cn.total_minor, Paise(47_200));

    let inv_after = block_on(PlatformCycleRepository::find_invoice_by_id(&store, &shop, &inv.id))
        .expect("q")
        .expect("inv after");
    assert_eq!(inv_after.outstanding_minor, Paise(70_800));
    let sub_after = block_on(PlatformSubscriptionRepository::find_subscription_by_shop(&store, &shop))
        .expect("q")
        .expect("sub");
    assert_eq!(sub_after.credit_balance_minor, Paise::ZERO);

    // Issue remaining ₹600 taxable credit note -> invoice hits PAID/CREDITED (`outstanding == 0`)!
    let _cn2 = block_on(PlatformBillingService::issue_credit_note(
        &store,
        &sink,
        &founder,
        IssueCreditNoteInput {
            shop_id: shop.clone(),
            original_invoice_id: inv.id.clone(),
            adjustment_kind: "VOID_SETTLE".to_string(),
            taxable_credit_minor: Paise(60_000),
            reason: "Final settlement waiver".to_string(),
            refund_mode: Some("CREDIT_BALANCE".to_string()),
            provider_refund_ref: None,
        },
        now + 60,
    ))
    .expect("cn2");
    let inv_final = block_on(PlatformCycleRepository::find_invoice_by_id(&store, &shop, &inv.id))
        .expect("q")
        .expect("inv final");
    assert_eq!(inv_final.outstanding_minor, Paise::ZERO);
    let over_res = block_on(PlatformBillingService::issue_credit_note(
        &store, &sink, &founder,
        IssueCreditNoteInput {
            shop_id: shop, original_invoice_id: inv.id, adjustment_kind: "OVER".into(),
            taxable_credit_minor: Paise(1_000), reason: "exceeds".into(),
            refund_mode: None, provider_refund_ref: None,
        },
        now + 70,
    ));
    assert!(matches!(over_res, Err(EngineError::Validation { .. })));
}
