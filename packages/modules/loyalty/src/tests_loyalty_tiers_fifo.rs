//! Real SQLite TDD tests for `storeos-loyalty` Foundation:
//! Standard lowest-tier min_spend=0 invariant, zero-float bps multipliers,
//! exclusions (tax/shipping/giftcard/credit), earn triggers, rolling-window tiers,
//! idempotent event rules, expiry sweeps, OCC abort & customer summary sync.
#![allow(clippy::expect_used)]

use crate::inputs::{
    AwardEventLoyaltyPointsInput, AwardOrderLoyaltyPointsInput, SaveLoyaltyProgramInput,
    SaveLoyaltyRuleInput, SaveLoyaltyTierInput,
};
use crate::models::{ClawbackPolicy, LoyaltyEarnTrigger, LoyaltyRuleKind};
use crate::service::LoyaltyService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use crate::validators::DAY_MS;
use futures::executor::block_on;
use serde_json::{json, Map};
use storeos_customer::inputs::CreateCustomerInput;
use storeos_customer::pii_crypto::CustomerPiiKeys;
use storeos_customer::CustomerService;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, OrderId, SecretString, ShopId};

#[test]
fn tdd_loyalty_program_tiers_bps_exclusions_rolling_window_events_expiry_and_customer_sync() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let now = 1_761_000_000_000_i64;
    block_on(LoyaltyService::apply_migrations(&store, now)).expect("loy mig");
    block_on(CustomerService::apply_migrations(&store, now)).expect("cust mig");

    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("cust_dek_key_32_bytes_secret_loy01".to_string()),
        SecretString::new("cust_hmac_key_32_bytes_secret_ly01".to_string()),
    )
    .expect("keys");
    let cust = block_on(CustomerService::create_customer(
        &store,
        &sink,
        &owner,
        &pii_keys,
        CreateCustomerInput {
            email: Some("ananya@example.in".to_string()),
            phone: Some("+919820012345".to_string()),
            first_name: Some("Ananya".to_string()),
            last_name: Some("Rao".to_string()),
            email_verified: true,
            phone_verified: true,
            ..Default::default()
        },
        now,
    ))
    .expect("cust");
    let sf_self = storefront_ctx(shop.clone(), Some(cust.id.clone()));
    let sf_other = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let guest_sf = storefront_ctx(shop.clone(), None);

    // 1. Default currency-bound INR program (1 pt / Rs 10 = 1_000 minor, 1 pt = Rs 0.50 = 50 minor)
    let prog = block_on(LoyaltyService::save_program(
        &store,
        &sink,
        &owner,
        SaveLoyaltyProgramInput {
            program_id: None,
            currency_code: CurrencyCode::INR,
            name: "Club Bharat".to_string(),
            points_label: "Coins".to_string(),
            is_active: true,
            is_default: true,
            earn_points_per_unit: 1,
            spend_unit_minor: 1_000,
            min_order_minor: 5_000,
            redemption_value_per_point_minor: 50,
            min_redeem_points: 10,
            max_redeem_bps: 5_000,
            exclude_tax: true,
            exclude_shipping: true,
            exclude_giftcard_purchase: true,
            exclude_credit_tender: true,
            point_expiry_days: Some(30),
            hold_ttl_ms: Some(900_000),
            clawback_policy: ClawbackPolicy::AllowNegativeDebt,
            earn_trigger_prepaid: Some(LoyaltyEarnTrigger::OnPaid),
            earn_trigger_cod: Some(LoyaltyEarnTrigger::OnDelivered),
            tier_eval_window_days: Some(90),
            allow_tier_downgrade: true,
        },
        now + 5,
    ))
    .expect("save program");
    assert_eq!(prog.currency_code, CurrencyCode::INR);

    // 2. Lowest tier must have min_spend_minor == 0
    let bad_tier = block_on(LoyaltyService::save_tier(
        &store,
        &sink,
        &owner,
        SaveLoyaltyTierInput {
            program_id: prog.id.clone(),
            slug: "bronze".to_string(),
            name: "Bronze".to_string(),
            rank_order: 0,
            min_spend_minor: 10_000,
            earn_multiplier_bps: 10_000,
            extra_perks: Map::new(),
            badge_color: Some("#CD7F32".to_string()),
        },
        now + 6,
    ))
    .expect_err("lowest tier min_spend != 0 must fail");
    assert!(matches!(bad_tier, EngineError::Validation { code: "LOWEST_TIER_REQUIRES_ZERO_SPEND", .. }));

    block_on(LoyaltyService::save_tier(
        &store, &sink, &owner,
        SaveLoyaltyTierInput {
            program_id: prog.id.clone(), slug: "bronze".to_string(), name: "Bronze".to_string(),
            rank_order: 0, min_spend_minor: 0, earn_multiplier_bps: 10_000,
            extra_perks: Map::new(), badge_color: Some("#CD7F32".to_string()),
        },
        now + 7,
    )).expect("bronze");
    block_on(LoyaltyService::save_tier(
        &store, &sink, &owner,
        SaveLoyaltyTierInput {
            program_id: prog.id.clone(), slug: "silver".to_string(), name: "Silver".to_string(),
            rank_order: 1, min_spend_minor: 30_000, earn_multiplier_bps: 15_000,
            extra_perks: Map::new(), badge_color: Some("#C0C0C0".to_string()),
        },
        now + 8,
    )).expect("silver 1.5x");
    block_on(LoyaltyService::save_tier(
        &store, &sink, &owner,
        SaveLoyaltyTierInput {
            program_id: prog.id.clone(), slug: "gold".to_string(), name: "Gold".to_string(),
            rank_order: 2, min_spend_minor: 100_000, earn_multiplier_bps: 20_000,
            extra_perks: Map::new(), badge_color: Some("#FFD700".to_string()),
        },
        now + 9,
    )).expect("gold 2.0x");

    // Non-monotonic threshold blocked
    assert!(matches!(
        block_on(LoyaltyService::save_tier(
            &store, &sink, &owner,
            SaveLoyaltyTierInput {
                program_id: prog.id.clone(), slug: "plat".to_string(), name: "Plat".to_string(),
                rank_order: 3, min_spend_minor: 90_000, earn_multiplier_bps: 25_000,
                extra_perks: Map::new(), badge_color: None,
            },
            now + 10,
        )),
        Err(EngineError::Validation { code: "TIER_THRESHOLD_NOT_MONOTONIC", .. })
    ));

    // Rules: signup event once-per-customer + apparel 1.5x category boost (max cap 50)
    block_on(LoyaltyService::save_rule(
        &store, &sink, &owner,
        SaveLoyaltyRuleInput {
            program_id: prog.id.clone(),
            rule_kind: LoyaltyRuleKind::EventBonus,
            title: "Welcome Bonus".to_string(),
            event_name: Some("signup".to_string()),
            conditions: Map::new(),
            bonus_points: 20,
            multiplier_bps: 10_000,
            max_points_cap: None,
            starts_at_ms: None,
            ends_at_ms: None,
            once_per_customer: true,
            is_active: true,
            priority: 10,
        },
        now + 11,
    )).expect("signup rule");
    let mut cat_cond = Map::new();
    cat_cond.insert("category_slug".to_string(), json!("kurta"));
    block_on(LoyaltyService::save_rule(
        &store, &sink, &owner,
        SaveLoyaltyRuleInput {
            program_id: prog.id.clone(),
            rule_kind: LoyaltyRuleKind::CategoryMultiplier,
            title: "Kurta Boost".to_string(),
            event_name: None,
            conditions: cat_cond,
            bonus_points: 10,
            multiplier_bps: 15_000,
            max_points_cap: Some(50),
            starts_at_ms: None,
            ends_at_ms: None,
            once_per_customer: false,
            is_active: true,
            priority: 20,
        },
        now + 12,
    )).expect("category rule");

    // 3. RBAC isolation: storefront cannot award or read another customer summary
    assert!(matches!(
        block_on(LoyaltyService::get_loyalty_summary(
            &store, &guest_sf, None, &cust.id, CurrencyCode::INR, now + 15
        )),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        block_on(LoyaltyService::get_loyalty_summary(
            &store, &sf_other, None, &cust.id, CurrencyCode::INR, now + 16
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Event bonus once per customer (+20 pts)
    let ev1 = block_on(LoyaltyService::award_points_for_event(
        &store, &sink, &owner,
        AwardEventLoyaltyPointsInput {
            program_id: prog.id.clone(), customer_id: cust.id.clone(),
            event_name: "signup".to_string(), reference_id: "reg_1".to_string(),
            idempotency_key: "ev-sign-1".to_string(),
        },
        now + 20,
    )).expect("signup award");
    assert_eq!(ev1.net_credited_points, 20);
    let ev2 = block_on(LoyaltyService::award_points_for_event(
        &store, &sink, &owner,
        AwardEventLoyaltyPointsInput {
            program_id: prog.id.clone(), customer_id: cust.id.clone(),
            event_name: "signup".to_string(), reference_id: "reg_2".to_string(),
            idempotency_key: "ev-sign-2".to_string(),
        },
        now + 21,
    )).expect("once per customer skips repeat");
    assert_eq!(ev2.net_credited_points, 0);

    // 4. COD order before delivery is deferred (0 pts); delivered COD awards with exclusions + Silver upgrade!
    let ord1 = OrderId::new();
    let deferred = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: None, customer_id: cust.id.clone(), order_id: ord1.clone(),
            currency_code: CurrencyCode::INR, is_cod: true, trigger: LoyaltyEarnTrigger::OnPlaced,
            items_gross_minor: 50_000, discount_minor: 0, tax_minor: 5_000, shipping_minor: 5_000,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0,
            category_slugs: vec![], idempotency_key: "cod-placed-1".to_string(),
        },
        now + 30,
    )).expect("cod placed deferred");
    assert!(deferred.trigger_deferred);

    // Eligible = (100_000 - 10_000) - (18_000 tax + 5_000 ship + 15_000 gc_buy + 12_000 credit) = 40_000
    // Base = 40_000 / 1_000 = 40 * Bronze(1.0x) = 40; Kurta rule adds 50% (20) + 10 bonus = 30 -> total 70
    // Rolling spend 40_000 >= 30_000 upgrades tier to Silver!
    let ord_paid = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: None, customer_id: cust.id.clone(), order_id: ord1,
            currency_code: CurrencyCode::INR, is_cod: true, trigger: LoyaltyEarnTrigger::OnDelivered,
            items_gross_minor: 100_000, discount_minor: 10_000, tax_minor: 18_000,
            shipping_minor: 5_000, giftcard_purchase_minor: 15_000, credit_tender_paid_minor: 12_000,
            category_slugs: vec!["kurta".to_string()], idempotency_key: "cod-deliv-1".to_string(),
        },
        now + 40,
    )).expect("cod delivered award");
    assert_eq!(ord_paid.eligible_spend_minor, 40_000);
    assert_eq!(ord_paid.net_credited_points, 70);
    assert_eq!(ord_paid.tier_upgraded_to.as_deref(), Some("silver"));
    assert_eq!(ord_paid.account.available_points, 90);

    // Idempotent replay produces zero duplicate points
    let replay = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: None, customer_id: cust.id.clone(), order_id: OrderId::new(),
            currency_code: CurrencyCode::INR, is_cod: true, trigger: LoyaltyEarnTrigger::OnDelivered,
            items_gross_minor: 100_000, discount_minor: 10_000, tax_minor: 18_000,
            shipping_minor: 5_000, giftcard_purchase_minor: 15_000, credit_tender_paid_minor: 12_000,
            category_slugs: vec![], idempotency_key: "cod-deliv-1".to_string(),
        },
        now + 41,
    )).expect("idem replay");
    assert_eq!(replay.net_credited_points, 0);
    assert_eq!(replay.account.available_points, 90);

    // 5. Verify synced Customer summary & Checkout Quote & Self-Storefront Summary
    let cust_synced = block_on(CustomerService::retrieve_customer(&store, &owner, &pii_keys, &cust.id))
        .expect("read synced customer");
    assert_eq!(cust_synced.loyalty_tier.as_deref(), Some("silver"));
    assert_eq!(cust_synced.loyalty_points, 90);

    let summary = block_on(LoyaltyService::get_loyalty_summary(
        &store, &sf_self, None, &cust.id, CurrencyCode::INR, now + 50,
    )).expect("self summary");
    assert_eq!(summary.next_tier.expect("gold").slug, "gold");
    assert_eq!(summary.points_needed_to_next_tier_minor, 60_000);

    let quote = block_on(LoyaltyService::quote_checkout_redemption(
        &store, &sf_self, None, &cust.id, CurrencyCode::INR, 8_000, now + 51,
    )).expect("quote");
    // Max 50% of 8_000 = 4_000 minor / 50 = 80 pts
    assert_eq!(quote.max_redeemable_points_for_order, 80);
    assert_eq!(quote.max_credit_minor, 4_000);

    // 6. OCC race on award_points_for_order aborts cleanly with Conflict (no extra points)
    store.arm_race_once(SqlStmt::new(
        "UPDATE loyalty_accounts SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&ord_paid.account.id).into()],
    ));
    let occ_err = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: None, customer_id: cust.id.clone(), order_id: OrderId::new(),
            currency_code: CurrencyCode::INR, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 20_000, discount_minor: 0, tax_minor: 0, shipping_minor: 0,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0,
            category_slugs: vec![], idempotency_key: "occ-award-race".to_string(),
        },
        now + 60,
    )).expect_err("OCC race must Conflict");
    assert!(matches!(occ_err, EngineError::Conflict { .. }));

    // 7. Expired lots sweep removes expired 30-day points and syncs customer to 0
    let swept = block_on(LoyaltyService::sweep_expired_point_lots(
        &store, &sink, &owner, Some(&ord_paid.account.id), now + 31 * DAY_MS,
    )).expect("sweep expired");
    assert_eq!(swept, 90);
    let cust_after_exp = block_on(CustomerService::retrieve_customer(&store, &owner, &pii_keys, &cust.id))
        .expect("synced zero");
    assert_eq!(cust_after_exp.loyalty_points, 0);
    assert!(sink.events.borrow().iter().any(|e| matches!(e, DomainEvent::LoyaltyPointsAwarded { points: 70, .. })));
}
