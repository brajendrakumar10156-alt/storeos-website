//! Suite 2 (TDD): RBI >= 24h Pre-Debit Notice Shield, Rs 15,000 AFA CIT Fallback,
//! Exponential Dunning (`1d->2d->4d->7d`), Credit Carry-Forward Auto-Settle & EndOfTerm Precedence.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CancelSubscriptionInput, RecordRenewalOutcomeInput, RegisterMandateInput,
    SubscribeCustomerInput, SwitchPlanInput,
};
use crate::models::{
    CycleStatus, MandateKind, MandateUsageMode, SubscriptionStatus, MIN_RBI_PRE_DEBIT_LEAD_HOURS,
};
use crate::models_ops::{CancelOption, ChargeMode, ProrationBehavior};
use crate::service::SubscriptionService;
use crate::test_sqlite::owner_ctx;
use crate::tests_plans_mandates::{
    create_plan, ist_ymd, monthly_plan_input, setup_store_env, test_keys,
};
use futures::executor::block_on;
use serde_json::Map;
use std::rc::Rc;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::locking::{LinearizableLock, MemoryLockStore};
use storeos_kernel::types::{CurrencyCode, Paise, PaymentId, SecretString};
use storeos_mod_common::billing_math::{DAY_MS, HOUR_MS};

#[test]
fn rbi_24h_pre_debit_shield_blocks_early_mit_and_enforces_15k_afa_fallback() {
    let (store, sink, shop, cust_a, cust_b) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);
    let locks: Rc<dyn LinearizableLock> = Rc::new(MemoryLockStore::new());

    // Normal plan Rs 1,000 (100_000 paise) & High-Value plan Rs 18,000 (1_800_000 > Rs 15,000 AFA limit)
    let normal_plan = create_plan(&store, &sink, &shop, monthly_plan_input("std-rbi", 100_000));
    let high_plan = create_plan(&store, &sink, &shop, monthly_plan_input("high-rbi", 1_800_000));

    let may1 = ist_ymd(2026, 5, 1);
    let mandate_a = block_on(SubscriptionService::register_mandate(
        &store, &sink, &owner, &keys,
        RegisterMandateInput {
            customer_id: cust_a.clone(), provider_id: "razorpay".into(),
            mandate_kind: MandateKind::UpiAutopay, usage_mode: MandateUsageMode::MultiUse,
            provider_mandate_ref: "m_rbi_a".into(), provider_mandate_token: SecretString::new("tok_rbi_a"),
            provider_customer_id: None, masked_instrument: "a@okhdfc".into(),
            currency_code: CurrencyCode::INR, max_amount_minor: Paise(2_500_000),
            frequency_hint: Some("MONTHLY".into()), valid_until_ms: None,
            customer_ip: None, activate_immediately: true, metadata: Map::new(),
        },
        may1,
    ))
    .expect("m_a");

    let mandate_b = block_on(SubscriptionService::register_mandate(
        &store, &sink, &owner, &keys,
        RegisterMandateInput {
            customer_id: cust_b.clone(), provider_id: "razorpay".into(),
            mandate_kind: MandateKind::UpiAutopay, usage_mode: MandateUsageMode::MultiUse,
            provider_mandate_ref: "m_rbi_b".into(), provider_mandate_token: SecretString::new("tok_rbi_b"),
            provider_customer_id: None, masked_instrument: "b@okicici".into(),
            currency_code: CurrencyCode::INR, max_amount_minor: Paise(2_500_000),
            frequency_hint: Some("MONTHLY".into()), valid_until_ms: None,
            customer_ip: None, activate_immediately: true, metadata: Map::new(),
        },
        may1,
    ))
    .expect("m_b");

    let sub_a = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_a), plan_id: normal_plan.id, mandate_id: Some(mandate_a.id),
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", may1,
    ))
    .expect("sub_a")
    .subscription;

    let sub_b = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_b), plan_id: high_plan.id, mandate_id: Some(mandate_b.id),
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", may1,
    ))
    .expect("sub_b")
    .subscription;

    // Case 1: Late sweep fires RIGHT AT due time before pre-debit notice was ever sent ->
    // MUST send Pre-Debit notice FIRST and BLOCK MIT debit until >= 24h elapse!
    let june1 = ist_ymd(2026, 6, 1);
    let r1 = block_on(SubscriptionService::run_billing_sweep(
        &store, locks.clone(), &sink, &owner, "SUB", june1,
    ))
    .expect("sweep 1");
    assert_eq!(r1.pre_debit_notified_count, 2);
    assert!(r1.mit_ready_cycles.is_empty());
    assert!(r1.cit_fallback_cycles.is_empty());
    assert!(sink.events_snapshot().iter().any(|e| matches!(e, DomainEvent::SubscriptionPreDebitDue { .. })));

    // Only 10 hours later (< 24h) -> STILL BLOCKED by RBI shield!
    let r2 = block_on(SubscriptionService::run_billing_sweep(
        &store, locks.clone(), &sink, &owner, "SUB", june1 + 10 * HOUR_MS,
    ))
    .expect("sweep 2");
    assert!(r2.mit_ready_cycles.is_empty());
    assert!(r2.cit_fallback_cycles.is_empty());

    // After 24h+1s -> sub_a triggers MIT, while sub_b (> Rs 15k) falls back to CIT!
    let r3 = block_on(SubscriptionService::run_billing_sweep(
        &store, locks, &sink, &owner, "SUB",
        june1 + MIN_RBI_PRE_DEBIT_LEAD_HOURS * HOUR_MS + 1_000,
    ))
    .expect("sweep 3");
    assert_eq!(r3.mit_ready_cycles.len(), 1);
    assert_eq!(r3.cit_fallback_cycles.len(), 1);

    let cyc_a_id = r3.mit_ready_cycles.first().expect("mit cycle").clone();
    let cycles_a = block_on(SubscriptionService::list_subscription_cycles(&store, &owner, &sub_a.id)).expect("cyc_a");
    let cyc_a = cycles_a.iter().find(|c| c.id == cyc_a_id).expect("mit cycle");
    assert_eq!(cyc_a.status, CycleStatus::ChargingMit);
    assert_eq!(cyc_a.charge_mode, ChargeMode::MitAutopay);

    let cyc_b_id = r3.cit_fallback_cycles.first().expect("cit cycle").clone();
    let cycles_b = block_on(SubscriptionService::list_subscription_cycles(&store, &owner, &sub_b.id)).expect("cyc_b");
    let cyc_b = cycles_b.iter().find(|c| c.id == cyc_b_id).expect("cit cycle");
    assert_eq!(cyc_b.status, CycleStatus::AwaitingCustomerAction);
    assert_eq!(cyc_b.charge_mode, ChargeMode::CitCheckout);
    assert_eq!(cyc_b.fallback_cit_reason.as_deref(), Some("RBI_AFA_LIMIT_EXCEEDED"));
}

#[test]
fn dunning_backoff_grace_exhaustion_credit_autosettle_and_cancel_precedence_work() {
    let (store, sink, shop, cust_a, cust_b) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);
    let locks: Rc<dyn LinearizableLock> = Rc::new(MemoryLockStore::new());

    let mut silver_in = monthly_plan_input("dunning-silver", 50_000);
    silver_in.require_rbi_pre_debit_notice = Some(false);
    silver_in.max_dunning_attempts = Some(3);
    silver_in.grace_period_days = Some(7);
    let silver = create_plan(&store, &sink, &shop, silver_in);

    let mut gold_in = monthly_plan_input("dunning-gold", 200_000);
    gold_in.require_rbi_pre_debit_notice = Some(false);
    let gold = create_plan(&store, &sink, &shop, gold_in);

    let mandate_a = block_on(SubscriptionService::register_mandate(
        &store, &sink, &owner, &keys,
        RegisterMandateInput {
            customer_id: cust_a.clone(), provider_id: "razorpay".into(),
            mandate_kind: MandateKind::CardMit, usage_mode: MandateUsageMode::MultiUse,
            provider_mandate_ref: "card_a".into(), provider_mandate_token: SecretString::new("tok_card_a"),
            provider_customer_id: None, masked_instrument: "VISA **** 4242".into(),
            currency_code: CurrencyCode::INR, max_amount_minor: Paise(500_000),
            frequency_hint: None, valid_until_ms: None, customer_ip: None,
            activate_immediately: true, metadata: Map::new(),
        },
        10_000,
    ))
    .expect("m_a");

    let may1 = ist_ymd(2026, 5, 1);
    let sub_a = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_a), plan_id: silver.id.clone(), mandate_id: Some(mandate_a.id),
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", may1,
    ))
    .expect("sub_a")
    .subscription;

    // Cust B subscribes Gold -> mid-cycle downgrade to Silver gives 75,000 credit!
    let sub_b = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_b), plan_id: gold.id, mandate_id: None,
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", may1,
    ))
    .expect("sub_b")
    .subscription;
    let may16 = may1 + 15 * DAY_MS; // ~halfway -> unused gold = ~103k, remaining silver = ~26k => net credit > 60k
    let (sub_b_down, _, _) = block_on(SubscriptionService::switch_subscription_plan(
        &store, &sink, &owner, &sub_b.id,
        SwitchPlanInput {
            expected_version: sub_b.version, target_plan_id: silver.id, new_qty: Some(1),
            proration_behavior: ProrationBehavior::ImmediateChargeOrCredit,
        },
        "SUB", may16,
    ))
    .expect("downgrade b");
    assert!(sub_b_down.credit_balance_minor.0 >= 59_000);

    // Renewal on June 1: sub_b auto-settles from credit (`CreditSettled`), sub_a enters `ChargingMit`
    let june1 = ist_ymd(2026, 6, 1);
    let rep = block_on(SubscriptionService::run_billing_sweep(
        &store, locks.clone(), &sink, &owner, "SUB", june1,
    ))
    .expect("sweep june1");
    assert_eq!(rep.credit_settled_cycles.len(), 1);
    assert_eq!(rep.mit_ready_cycles.len(), 1);
    let cyc_a_id = rep.mit_ready_cycles.first().expect("mit ready").clone();

    // Exponential dunning failures: Attempt 1 (+1d), Attempt 2 (+2d), Attempt 3 -> Expired!
    let mut cur_sub = block_on(SubscriptionService::retrieve_subscription(&store, &owner, &sub_a.id)).expect("sub_a");
    let mut cur_cyc = block_on(SubscriptionService::list_subscription_cycles(&store, &owner, &sub_a.id))
        .expect("list")
        .into_iter()
        .find(|c| c.id == cyc_a_id)
        .expect("cyc");
    (cur_sub, cur_cyc) = block_on(SubscriptionService::record_renewal_outcome(
        &store, locks.clone(), &sink, &owner, &sub_a.id,
        RecordRenewalOutcomeInput {
            cycle_id: cyc_a_id.clone(), expected_subscription_version: cur_sub.version,
            expected_cycle_version: cur_cyc.version, charge_succeeded: false, amount_paid_minor: None,
            payment_id: None, provider_payment_ref: None, external_invoice_id: None, order_id: None,
            gst_invoice_id: None, failure_code: Some("INSUFFICIENT_FUNDS".into()), failure_reason: None,
        },
        june1 + 1_000,
    ))
    .expect("fail 1");
    assert_eq!(cur_sub.status, SubscriptionStatus::PastDue);
    assert_eq!(cur_cyc.next_retry_at_ms, Some(june1 + 1_000 + DAY_MS));

    // Billing sweep before retry window keeps cycle Retrying; at +1d re-enters ChargingMit!
    let r_early_retry = block_on(SubscriptionService::run_billing_sweep(
        &store, locks.clone(), &sink, &owner, "SUB", june1 + 12 * HOUR_MS,
    ))
    .expect("early retry sweep");
    assert!(r_early_retry.mit_ready_cycles.is_empty());
    let r_due_retry = block_on(SubscriptionService::run_billing_sweep(
        &store, locks.clone(), &sink, &owner, "SUB", june1 + 1_000 + DAY_MS,
    ))
    .expect("due retry sweep");
    assert_eq!(r_due_retry.mit_ready_cycles, vec![cyc_a_id.clone()]);
    cur_cyc = block_on(SubscriptionService::list_subscription_cycles(&store, &owner, &sub_a.id))
        .expect("list")
        .into_iter()
        .find(|c| c.id == cyc_a_id)
        .expect("cyc");
    assert_eq!(cur_cyc.status, CycleStatus::ChargingMit);

    (cur_sub, cur_cyc) = block_on(SubscriptionService::record_renewal_outcome(
        &store, locks.clone(), &sink, &owner, &sub_a.id,
        RecordRenewalOutcomeInput {
            cycle_id: cyc_a_id.clone(), expected_subscription_version: cur_sub.version,
            expected_cycle_version: cur_cyc.version, charge_succeeded: false, amount_paid_minor: None,
            payment_id: None, provider_payment_ref: None, external_invoice_id: None, order_id: None,
            gst_invoice_id: None, failure_code: Some("ISSUER_DOWN".into()), failure_reason: None,
        },
        june1 + 1_000 + DAY_MS,
    ))
    .expect("fail 2");
    assert_eq!(cur_cyc.next_retry_at_ms, Some(june1 + 1_000 + 3 * DAY_MS)); // +2d

    (cur_sub, cur_cyc) = block_on(SubscriptionService::record_renewal_outcome(
        &store, locks.clone(), &sink, &owner, &sub_a.id,
        RecordRenewalOutcomeInput {
            cycle_id: cyc_a_id, expected_subscription_version: cur_sub.version,
            expected_cycle_version: cur_cyc.version, charge_succeeded: false, amount_paid_minor: None,
            payment_id: None, provider_payment_ref: None, external_invoice_id: None, order_id: None,
            gst_invoice_id: None, failure_code: Some("EXPIRED_CARD".into()), failure_reason: None,
        },
        june1 + 1_000 + 3 * DAY_MS,
    ))
    .expect("fail 3");
    assert_eq!(cur_sub.status, SubscriptionStatus::Expired);
    assert_eq!(cur_cyc.status, CycleStatus::Failed);

    // EndOfTerm cancel precedence on sub_b: schedule cancel now, sweep at July 1 must CANCELED not charge!
    let sub_b_cur = block_on(SubscriptionService::retrieve_subscription(&store, &owner, &sub_b.id)).expect("b");
    let _ = block_on(SubscriptionService::cancel_subscription(
        &store, &sink, &owner, &sub_b.id,
        CancelSubscriptionInput {
            expected_version: sub_b_cur.version, cancel_option: CancelOption::EndOfTerm,
            cancel_at_ms: None, reason: Some("done".into()), force_merchant_override: false,
        },
        june1 + 5_000,
    ))
    .expect("cancel eot");
    let july1 = ist_ymd(2026, 7, 1);
    let r_july = block_on(SubscriptionService::run_billing_sweep(
        &store, locks, &sink, &owner, "SUB", july1,
    ))
    .expect("sweep july1");
    assert_eq!(r_july.scheduled_stopped_or_paused_count, 1);
    assert!(r_july.credit_settled_cycles.is_empty());
    let final_b = block_on(SubscriptionService::retrieve_subscription(&store, &owner, &sub_b.id)).expect("final b");
    assert_eq!(final_b.status, SubscriptionStatus::Canceled);
}
