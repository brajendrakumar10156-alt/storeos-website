//! Suite 1B (TDD): Calendar Tarikh Anchor, 15d Refill Interval, Mid-Cycle Upgrade/Downgrade Proration,
//! Pause/Resume/Skip/Min-Cycles Cancel & Buyer IDOR Guards.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CancelSubscriptionInput, EstimatePlanSwitchInput, PauseSubscriptionInput,
    SubscribeCustomerInput, SwitchPlanInput,
};
use crate::models::SubscriptionStatus;
use crate::models_ops::{CancelOption, PauseOption, ProrationBehavior, SubscriptionInvoiceStatus};
use crate::service::SubscriptionService;
use crate::test_sqlite::{buyer_ctx, owner_ctx};
use crate::tests_plans_mandates::{create_plan, ist_ymd, monthly_plan_input, setup_store_env, test_keys};
use futures::executor::block_on;
use serde_json::Map;
use storeos_kernel::types::{EngineError, Paise, PaymentId};
use storeos_mod_common::BillingInterval;

#[test]
fn tarikh_jan31_anchor_15day_interval_and_upgrade_downgrade_proration_work() {
    let (store, sink, shop, cust_a, _) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);

    let silver = create_plan(&store, &sink, &shop, monthly_plan_input("silver", 100_000));
    let gold = create_plan(&store, &sink, &shop, monthly_plan_input("gold", 200_000));
    let mut refill_in = monthly_plan_input("refill-15d", 40_000);
    refill_in.billing_interval = BillingInterval::Day;
    refill_in.interval_count = 15;
    refill_in.follow_calendar_months = false;
    let refill = create_plan(&store, &sink, &shop, refill_in);

    // Jan 31 -> Feb 28 preserving anchor_day = 31
    let jan31 = ist_ymd(2026, 1, 31);
    let sub_out = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_a.clone()), plan_id: silver.id.clone(), mandate_id: None,
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: Some("pay_init".into()), timezone_override: None,
            timezone_offset_secs_override: None, seller_state_code: Some("27".into()),
            buyer_state_code: Some("27".into()), buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", jan31,
    ))
    .expect("sub tarikh");
    assert_eq!(sub_out.subscription.anchor_day, 31);
    assert_eq!(sub_out.subscription.current_period_start_ms, jan31);
    assert_eq!(sub_out.subscription.current_period_end_ms, ist_ymd(2026, 2, 28));
    assert_eq!(sub_out.initial_invoice.expect("inv").status, SubscriptionInvoiceStatus::Paid);

    // Midpoint Feb 14: Upgrade Silver (1000) -> Gold (2000)
    let feb14 = ist_ymd(2026, 2, 14);
    let est_up = block_on(SubscriptionService::estimate_plan_switch(
        &store, &owner, &sub_out.subscription.id,
        EstimatePlanSwitchInput {
            target_plan_id: gold.id.clone(), new_qty: Some(1),
            proration_behavior: ProrationBehavior::ImmediateChargeOrCredit,
        },
        feb14,
    ))
    .expect("est upgrade");
    assert_eq!(est_up.proration_delta_minor, 50_000);
    assert_eq!(est_up.immediate_payable_minor, Paise(59_000));

    let (upgraded, delta_cycle, delta_inv) = block_on(SubscriptionService::switch_subscription_plan(
        &store, &sink, &owner, &sub_out.subscription.id,
        SwitchPlanInput {
            expected_version: sub_out.subscription.version, target_plan_id: gold.id,
            new_qty: Some(1), proration_behavior: ProrationBehavior::ImmediateChargeOrCredit,
        },
        "SUB", feb14,
    ))
    .expect("upgrade");
    assert_eq!(upgraded.recurring_subtotal_minor, Paise(200_000));
    assert_eq!(delta_cycle.expect("delta cycle").total_due_minor, Paise(59_000));
    assert!(delta_inv.is_some());

    // Downgrade Gold (2000) -> Silver (1000) at feb14 -> +50,000 paise carry-forward credit
    let (downgraded, down_cycle, _) = block_on(SubscriptionService::switch_subscription_plan(
        &store, &sink, &owner, &upgraded.id,
        SwitchPlanInput {
            expected_version: upgraded.version, target_plan_id: silver.id,
            new_qty: Some(1), proration_behavior: ProrationBehavior::ImmediateChargeOrCredit,
        },
        "SUB", feb14,
    ))
    .expect("downgrade");
    assert_eq!(downgraded.credit_balance_minor, Paise(50_000));
    assert!(down_cycle.is_none());

    // 15-day interval test
    let d15 = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_a), plan_id: refill.id, mandate_id: None,
            merchant_reference_id: None, qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()),
            provider_payment_ref: None, timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("29".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", jan31,
    ))
    .expect("15d");
    assert_eq!(d15.subscription.current_period_end_ms, ist_ymd(2026, 2, 15));
}

#[test]
fn pause_resume_skip_min_cycles_cancel_and_buyer_idor_enforced() {
    let (store, sink, shop, cust_a, cust_b) = setup_store_env();
    let keys = test_keys();
    let owner = owner_ctx(&shop);
    let buyer_a = buyer_ctx(&shop, &cust_a);
    let buyer_b = buyer_ctx(&shop, &cust_b);

    let mut plan_in = monthly_plan_input("lockin", 50_000);
    plan_in.min_cycles = Some(2);
    let plan = create_plan(&store, &sink, &shop, plan_in);

    let t0 = ist_ymd(2026, 5, 10);
    let sub = block_on(SubscriptionService::subscribe_customer(
        &store, &sink, &owner, &keys,
        SubscribeCustomerInput {
            customer_id: Some(cust_a), plan_id: plan.id, mandate_id: None, merchant_reference_id: None,
            qty: 1, items: vec![], initial_payment_id: Some(PaymentId::new()), provider_payment_ref: None,
            timezone_override: None, timezone_offset_secs_override: None,
            seller_state_code: Some("27".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, metadata: Map::new(),
        },
        "SUB", t0,
    ))
    .expect("sub")
    .subscription;

    assert!(matches!(
        block_on(SubscriptionService::retrieve_subscription(&store, &buyer_b, &sub.id)),
        Err(EngineError::Forbidden { .. })
    ));

    // Buyer cannot force immediate cancel before min_cycles = 2
    assert!(matches!(
        block_on(SubscriptionService::cancel_subscription(
            &store, &sink, &buyer_a, &sub.id,
            CancelSubscriptionInput {
                expected_version: sub.version, cancel_option: CancelOption::Immediately,
                cancel_at_ms: None, reason: Some("leave early".into()), force_merchant_override: true,
            },
            t0 + 1_000,
        )),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        block_on(SubscriptionService::cancel_subscription(
            &store, &sink, &buyer_a, &sub.id,
            CancelSubscriptionInput {
                expected_version: sub.version, cancel_option: CancelOption::Immediately,
                cancel_at_ms: None, reason: Some("leave early".into()), force_merchant_override: false,
            },
            t0 + 1_000,
        )),
        Err(EngineError::Validation { code: "MIN_CYCLES_LOCKED", .. })
    ));

    let skipped = block_on(SubscriptionService::skip_next_cycle(
        &store, &sink, &buyer_a, &sub.id, sub.version, t0 + 2_000,
    ))
    .expect("skip");
    assert_eq!(skipped.skipped_cycles, 1);
    assert_eq!(skipped.next_billing_at_ms, ist_ymd(2026, 7, 10));

    let paused = block_on(SubscriptionService::pause_subscription(
        &store, &sink, &buyer_a, &skipped.id,
        PauseSubscriptionInput {
            expected_version: skipped.version, pause_option: PauseOption::Immediately,
            pause_at_ms: None, auto_resume_at_ms: Some(ist_ymd(2026, 6, 15)), reason: Some("vacation".into()),
        },
        t0 + 3_000,
    ))
    .expect("pause");
    assert_eq!(paused.status, SubscriptionStatus::Paused);

    let resumed = block_on(SubscriptionService::resume_subscription(
        &store, &sink, &buyer_a, &paused.id, paused.version, ist_ymd(2026, 6, 1),
    ))
    .expect("resume");
    assert_eq!(resumed.status, SubscriptionStatus::Active);

    let eot_cancel = block_on(SubscriptionService::cancel_subscription(
        &store, &sink, &buyer_a, &resumed.id,
        CancelSubscriptionInput {
            expected_version: resumed.version, cancel_option: CancelOption::EndOfTerm,
            cancel_at_ms: None, reason: Some("after period".into()), force_merchant_override: false,
        },
        ist_ymd(2026, 6, 2),
    ))
    .expect("eot cancel");
    assert!(eot_cancel.cancel_at_period_end);

    let final_canceled = block_on(SubscriptionService::cancel_subscription(
        &store, &sink, &owner, &eot_cancel.id,
        CancelSubscriptionInput {
            expected_version: eot_cancel.version, cancel_option: CancelOption::Immediately,
            cancel_at_ms: None, reason: Some("force immediate".into()), force_merchant_override: true,
        },
        ist_ymd(2026, 6, 3),
    ))
    .expect("force cancel");
    assert_eq!(final_canceled.status, SubscriptionStatus::Canceled);

    // Restart canceled subscription -> clean fresh active/trialing period with reset counters
    let restarted = block_on(SubscriptionService::restart_subscription(
        &store, &sink, &buyer_a, &final_canceled.id, final_canceled.version, ist_ymd(2026, 6, 4),
    ))
    .expect("restart");
    assert_eq!(restarted.status, SubscriptionStatus::Active);
    assert_eq!(restarted.next_billing_at_ms, ist_ymd(2026, 7, 4));
    assert_eq!(restarted.dunning_attempt, 0);
    assert!(!restarted.cancel_at_period_end);

    // list_customer_mandates enforces buyer IDOR
    assert!(matches!(
        block_on(SubscriptionService::list_customer_mandates(&store, &buyer_b, &restarted.customer_id)),
        Err(EngineError::Forbidden { .. })
    ));
    let listed_m = block_on(SubscriptionService::list_customer_mandates(&store, &buyer_a, &restarted.customer_id))
        .expect("list mandates");
    assert!(listed_m.is_empty());
}
