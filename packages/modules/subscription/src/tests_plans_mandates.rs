//! Suite 1A (TDD): Plans CRUD, Zero-Plaintext Sealed Mandate Vault, Trial & Setup Fee CIT.
#![allow(clippy::expect_used)]

use crate::inputs::{
    ConfirmInitialCheckoutInput, CreatePlanInput, PlanItemInput, RegisterMandateInput,
    SubscribeCustomerInput, UpdatePlanInput,
};
use crate::migrations::apply_migrations;
use crate::models::{
    CycleKind, CycleStatus, MandateKind, MandateStatus, MandateUsageMode, PlanItemKind, PlanKind,
    SubscriptionCryptoKeys, SubscriptionPlanDto, SubscriptionStatus,
};
use crate::service::SubscriptionService;
use crate::test_sqlite::{buyer_ctx, owner_ctx, SqliteTestStore, TestEventSink};
use chrono::{FixedOffset, TimeZone};
use futures::executor::block_on;
use serde_json::Map;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, EngineError, Paise, PaymentId, ProductId, SecretString, ShopId,
};
use storeos_mod_common::{AnchorDayPolicy, BillingInterval, IST_OFFSET_SECS};
use storeos_tax::models_gst::GstMode;
use storeos_tax::models_gst_inputs::SaveTaxConfigInput;
use storeos_tax::GstService;

pub(crate) fn ist_ymd(y: i32, m: u32, d: u32) -> i64 {
    FixedOffset::east_opt(IST_OFFSET_SECS)
        .expect("ist")
        .with_ymd_and_hms(y, m, d, 10, 0, 0)
        .single()
        .expect("dt")
        .timestamp_millis()
}

pub(crate) fn test_keys() -> SubscriptionCryptoKeys {
    SubscriptionCryptoKeys {
        master_seal_key: SecretString::new("0123456789abcdef0123456789abcdef_master"),
        hmac_index_key: SecretString::new("fedcba9876543210fedcba9876543210_hmac"),
    }
}

pub(crate) fn setup_store_env() -> (SqliteTestStore, TestEventSink, ShopId, CustomerId, CustomerId) {
    let store = SqliteTestStore::new();
    let sink = TestEventSink::default();
    block_on(storeos_store::apply_migrations(&store, 1_000)).expect("store");
    block_on(storeos_customer::apply_migrations(&store, 1_000)).expect("customer");
    block_on(storeos_payment::apply_migrations(&store, 1_000)).expect("payment");
    block_on(storeos_tax::apply_migrations(&store, 1_000)).expect("tax");
    block_on(apply_migrations(&store, 1_000)).expect("sub");

    let shop = ShopId::new();
    let cust_a = CustomerId::new();
    let cust_b = CustomerId::new();
    block_on(store.exec_batch_atomic(vec![
        SqlStmt::new(
            "INSERT INTO stores (id, name, slug, timezone, operational_status, version, created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, 1, 1000, 1000)",
            vec![(&shop).into(), "Roastery Co".into(), "roastery-co".into(), "Asia/Kolkata".into(), "ACTIVE".into()],
        ),
        SqlStmt::new(
            "INSERT INTO customers (id, shop_id, account_type, status, gst_category, version, created_at_ms, updated_at_ms) VALUES (?, ?, 'INDIVIDUAL', 'ACTIVE', 'CONSUMER', 1, 1000, 1000)",
            vec![(&cust_a).into(), (&shop).into()],
        ),
        SqlStmt::new(
            "INSERT INTO customers (id, shop_id, account_type, status, gst_category, version, created_at_ms, updated_at_ms) VALUES (?, ?, 'INDIVIDUAL', 'ACTIVE', 'CONSUMER', 1, 1000, 1000)",
            vec![(&cust_b).into(), (&shop).into()],
        ),
    ]))
    .expect("seed store and customers");

    let owner = owner_ctx(&shop);
    block_on(GstService::save_tax_config(
        &store, &sink, &owner,
        SaveTaxConfigInput {
            gst_mode: GstMode::ExclusiveB2B,
            composition_rate_ppm: 0,
            default_gstin_profile_id: None,
            seller_state_code: Some("27".into()),
            annual_turnover_minor: 0,
            eway_threshold_minor: 5_000_000,
            einvoice_turnover_threshold_minor: 500_000_000,
            require_verified_gstin: false,
            enable_tcs_tds: false,
            b2cl_threshold_minor: 25_000_000,
            rounding_mode: Default::default(),
            cash_rounding_interval_minor: 1,
            shipping_tax_strategy: Default::default(),
            fixed_shipping_tax_bps: 0,
            shipping_sac_code: "996812".into(),
            seller_upi_vpa: None,
        },
        1_000,
    ))
    .expect("save gst config");
    (store, sink, shop, cust_a, cust_b)
}

pub(crate) fn monthly_plan_input(slug: &str, base_minor: i64) -> CreatePlanInput {
    CreatePlanInput {
        slug: slug.into(),
        name: format!("Plan {slug}"),
        description: Some("Roast subscription".into()),
        plan_kind: Some(PlanKind::Plan),
        is_public: Some(true),
        billing_interval: BillingInterval::Month,
        interval_count: 1,
        follow_calendar_months: false,
        anchor_day_policy: Some(AnchorDayPolicy::SubscriptionStart),
        custom_anchor_day: None,
        invoice_timing: None,
        days_before_start: None,
        is_prepaid: Some(true),
        currency_code: CurrencyCode::INR,
        base_amount_minor: Paise(base_minor),
        setup_fee_minor: None,
        trial_days: None,
        trial_requires_mandate: None,
        subscribe_discount_bps: Some(0),
        min_cycles: Some(0),
        max_cycles: None,
        primary_product_id: Some(ProductId::new()),
        primary_variant_id: None,
        hsn_sac_code: Some("090121".into()),
        gst_rate_bps: Some(1800),
        tax_inclusive: Some(false),
        max_dunning_attempts: Some(3),
        grace_period_days: Some(7),
        days_until_due: Some(0),
        cancel_after_grace: Some(true),
        late_fee_bps: Some(0),
        require_rbi_pre_debit_notice: Some(true),
        pre_debit_lead_hours: Some(26),
        auto_debit_afa_limit_minor: Some(Paise(1_500_000)),
        max_late_catchup_cycles: Some(1),
        pause_max_days: Some(60),
        allow_buyer_pause: Some(true),
        allow_buyer_skip: Some(true),
        allow_buyer_plan_switch: Some(true),
        items: vec![PlanItemInput {
            item_kind: PlanItemKind::BaseItem,
            product_id: Some(ProductId::new()),
            variant_id: None,
            title: "Filter Coffee Pack".into(),
            hsn_sac_code: Some("090121".into()),
            unit_amount_minor: Paise(base_minor),
            default_qty: 1,
            is_qty_mutable: true,
            min_qty: 1,
            max_qty: 10,
            gst_rate_bps: 1800,
            sort_order: 0,
        }],
        metadata: Map::new(),
    }
}

pub(crate) fn create_plan(
    store: &SqliteTestStore, sink: &TestEventSink, shop: &ShopId, input: CreatePlanInput,
) -> SubscriptionPlanDto {
    block_on(SubscriptionService::create_plan(store, sink, &owner_ctx(shop), input, 5_000)).expect("plan")
}

#[test]
fn plan_and_sealed_mandate_vault_encrypt_all_tokens_and_isolate_shops() {
    let (store, sink, shop, cust_a, cust_b) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);
    let buyer_a = buyer_ctx(&shop, &cust_a);
    let buyer_b = buyer_ctx(&shop, &cust_b);

    let plan = create_plan(&store, &sink, &shop, monthly_plan_input("silver", 100_000));
    assert_eq!(plan.items.len(), 1);

    // OCC failure on stale plan version
    assert!(matches!(
        block_on(SubscriptionService::update_plan(
            &store, &sink, &owner, &plan.id,
            UpdatePlanInput {
                expected_version: 99,
                name: Some("Hacked".into()),
                description: None, is_active: None, is_public: None, base_amount_minor: None,
                subscribe_discount_bps: None, max_dunning_attempts: None, grace_period_days: None,
                require_rbi_pre_debit_notice: None, pre_debit_lead_hours: None,
                auto_debit_afa_limit_minor: None, allow_buyer_pause: None, allow_buyer_skip: None,
                allow_buyer_plan_switch: None, metadata: None,
            },
            6_000,
        )),
        Err(EngineError::Conflict { .. })
    ));

    // Buyer cannot bypass PSP verification with activate_immediately = true
    assert!(matches!(
        block_on(SubscriptionService::register_mandate(
            &store, &sink, &buyer_a, &keys,
            RegisterMandateInput {
                customer_id: cust_a.clone(), provider_id: "razorpay".into(),
                mandate_kind: MandateKind::UpiAutopay, usage_mode: MandateUsageMode::MultiUse,
                provider_mandate_ref: "rzp_bypass".into(),
                provider_mandate_token: SecretString::new("tok_bypass"), provider_customer_id: None,
                masked_instrument: "satya@okicici".into(), currency_code: CurrencyCode::INR,
                max_amount_minor: Paise(500_000), frequency_hint: None, valid_until_ms: None,
                customer_ip: Some("203.0.113.10".into()), activate_immediately: true, metadata: Map::new(),
            },
            7_000,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    let raw_tok = "tok_live_secret_mandate_987654";
    let raw_pcust = "cust_live_rzp_12345";
    let raw_ref = "auth_rzp_mandate_001";
    let mandate = block_on(SubscriptionService::register_mandate(
        &store, &sink, &owner, &keys,
        RegisterMandateInput {
            customer_id: cust_a.clone(), provider_id: "razorpay".into(),
            mandate_kind: MandateKind::UpiAutopay, usage_mode: MandateUsageMode::MultiUse,
            provider_mandate_ref: raw_ref.into(), provider_mandate_token: SecretString::new(raw_tok),
            provider_customer_id: Some(SecretString::new(raw_pcust)),
            masked_instrument: "satya@okicici".into(), currency_code: CurrencyCode::INR,
            max_amount_minor: Paise(500_000), frequency_hint: Some("MONTHLY".into()),
            valid_until_ms: None, customer_ip: Some("203.0.113.10".into()),
            activate_immediately: true, metadata: Map::new(),
        },
        8_000,
    ))
    .expect("register mandate");
    assert_eq!(mandate.status, MandateStatus::Active);

    let row = block_on(store.query_one_opt(
        "SELECT provider_mandate_token_sealed, provider_customer_id_sealed, provider_mandate_ref_hmac FROM subscription_mandates WHERE id = ?",
        vec![(&mandate.id).into()],
    ))
    .expect("q")
    .expect("row");
    let tok_sealed = row.get("provider_mandate_token_sealed").and_then(|v| v.as_str()).expect("tok");
    assert!(tok_sealed.starts_with("v2:") && !tok_sealed.contains(raw_tok));
    let pcust_sealed = row.get("provider_customer_id_sealed").and_then(|v| v.as_str()).expect("pcust");
    assert!(pcust_sealed.starts_with("v2:") && !pcust_sealed.contains(raw_pcust));
    let ref_hmac = row.get("provider_mandate_ref_hmac").and_then(|v| v.as_str()).expect("hmac");
    assert!(!ref_hmac.contains(raw_ref));

    let unsealed = block_on(SubscriptionService::unseal_mandate_token(&store, &shop, &mandate.id, &keys)).expect("unseal");
    assert_eq!(unsealed.expose_secret(), raw_tok);
    assert!(block_on(SubscriptionService::unseal_mandate_token(&store, &ShopId::new(), &mandate.id, &keys)).is_err());

    assert!(matches!(
        block_on(SubscriptionService::revoke_mandate(&store, &sink, &buyer_b, &mandate.id, mandate.version, None, 9_000)),
        Err(EngineError::Forbidden { .. })
    ));
    let revoked = block_on(SubscriptionService::revoke_mandate(
        &store, &sink, &buyer_a, &mandate.id, mandate.version, Some("customer choice".into()), 9_500,
    ))
    .expect("revoke");
    assert_eq!(revoked.status, MandateStatus::Revoked);
}

#[test]
fn subscribe_trial_setup_fee_and_portal_secret_single_use_and_expiry() {
    let (store, sink, shop, cust_a, cust_b) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);
    let buyer_a = buyer_ctx(&shop, &cust_a);
    let buyer_b = buyer_ctx(&shop, &cust_b);

    let mut plan_in = monthly_plan_input("trial-pro", 100_000);
    plan_in.trial_days = Some(7);
    plan_in.trial_requires_mandate = Some(true);
    plan_in.setup_fee_minor = Some(Paise(50_000));
    let plan = create_plan(&store, &sink, &shop, plan_in);

    let now = ist_ymd(2026, 4, 1);
    assert!(matches!(
        block_on(SubscriptionService::subscribe_customer(
            &store, &sink, &buyer_a, &keys,
            SubscribeCustomerInput {
                customer_id: None, plan_id: plan.id.clone(), mandate_id: None, merchant_reference_id: None,
                qty: 1, items: vec![], initial_payment_id: None, provider_payment_ref: None,
                timezone_override: None, timezone_offset_secs_override: None,
                seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
                buyer_gstin: None, metadata: Map::new(),
            },
            "SUB", now,
        )),
        Err(EngineError::Validation { code: "TRIAL_MANDATE_REQUIRED", .. })
    ));

    let mandate = block_on(SubscriptionService::register_mandate(
        &store, &sink, &owner, &keys,
        RegisterMandateInput {
            customer_id: cust_a, provider_id: "razorpay".into(),
            mandate_kind: MandateKind::UpiAutopay, usage_mode: MandateUsageMode::MultiUse,
            provider_mandate_ref: "m_trial_1".into(), provider_mandate_token: SecretString::new("tok_trial_1"),
            provider_customer_id: None, masked_instrument: "a@upi".into(), currency_code: CurrencyCode::INR,
            max_amount_minor: Paise(500_000), frequency_hint: None, valid_until_ms: None,
            customer_ip: None, activate_immediately: true, metadata: Map::new(),
        },
        now,
    ))
    .expect("mandate");

    // IDOR check: buyer_a cannot subscribe on behalf of cust_b
    assert!(matches!(
        block_on(SubscriptionService::subscribe_customer(
            &store, &sink, &buyer_a, &keys,
            SubscribeCustomerInput {
                customer_id: Some(cust_b), plan_id: plan.id.clone(), mandate_id: Some(mandate.id.clone()),
                merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: None,
                provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
                seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
                buyer_gstin: None, metadata: Map::new(),
            },
            "SUB", now,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    let outcome = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &buyer_a, &keys,
        SubscribeCustomerInput {
            customer_id: None, plan_id: plan.id, mandate_id: Some(mandate.id),
            merchant_reference_id: Some("ORD-TRIAL-1".into()), qty: 1, items: vec![],
            initial_payment_id: None, provider_payment_ref: None, timezone_override: None,
            timezone_offset_secs_override: None, seller_state_code: Some("27".into()),
            buyer_state_code: Some("27".into()), buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", now,
    ))
    .expect("subscribe trial");
    assert_eq!(outcome.subscription.status, SubscriptionStatus::Trialing);
    let init_cycle = outcome.initial_cycle.expect("setup cycle");
    assert_eq!(init_cycle.cycle_kind, CycleKind::Initial);
    assert_eq!(init_cycle.status, CycleStatus::AwaitingCustomerAction);
    assert_eq!(init_cycle.total_due_minor, Paise(59_000));
    let secret = outcome.portal_client_secret.expect("portal secret");

    // Wrong buyer & expired secret (>15m) rejected
    assert!(matches!(
        block_on(SubscriptionService::confirm_initial_checkout(
            &store, &sink, &buyer_b, &keys, &outcome.subscription.id,
            ConfirmInitialCheckoutInput {
                expected_version: outcome.subscription.version,
                portal_client_secret: Some(SecretString::new(&secret)),
                mandate_id: None, payment_id: Some(PaymentId::new()), provider_payment_ref: None,
            },
            now + 60_000,
        )),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        block_on(SubscriptionService::confirm_initial_checkout(
            &store, &sink, &buyer_a, &keys, &outcome.subscription.id,
            ConfirmInitialCheckoutInput {
                expected_version: outcome.subscription.version,
                portal_client_secret: Some(SecretString::new(&secret)),
                mandate_id: None, payment_id: Some(PaymentId::new()), provider_payment_ref: None,
            },
            now + 16 * 60_000,
        )),
        Err(EngineError::Unauthorized(_))
    ));

    let (confirmed_sub, paid_cycle) = block_on(SubscriptionService::confirm_initial_checkout(
        &store, &sink, &buyer_a, &keys, &outcome.subscription.id,
        ConfirmInitialCheckoutInput {
            expected_version: outcome.subscription.version,
            portal_client_secret: Some(SecretString::new(&secret)),
            mandate_id: None, payment_id: Some(PaymentId::new()), provider_payment_ref: Some("pay_rzp_1".into()),
        },
        now + 5 * 60_000,
    ))
    .expect("confirm setup");
    assert_eq!(paid_cycle.status, CycleStatus::Paid);
    assert!(matches!(
        block_on(SubscriptionService::confirm_initial_checkout(
            &store, &sink, &buyer_a, &keys, &confirmed_sub.id,
            ConfirmInitialCheckoutInput {
                expected_version: confirmed_sub.version,
                portal_client_secret: Some(SecretString::new(&secret)),
                mandate_id: None, payment_id: Some(PaymentId::new()), provider_payment_ref: None,
            },
            now + 6 * 60_000,
        )),
        Err(EngineError::Unauthorized(_) | EngineError::Conflict { .. })
    ));
}
