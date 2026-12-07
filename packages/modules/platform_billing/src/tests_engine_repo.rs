//! Unit & SQLite tests for schema migrations, FSM transitions, and dynamic validators.
#![allow(clippy::expect_used)]

use crate::models::{
    PlatformCycleStatus, PlatformMandateStatus, PlatformPayoutStatus, PlatformSubscriptionState,
};
use crate::repository::PlatformBillingRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::test_sqlite::bootstrap_all;
use crate::validators::{
    validate_cycle_transition, validate_mandate_transition, validate_payout_transition,
    validate_rbi_policy_bounds, validate_subscription_transition,
};
use futures::executor::block_on;
use storeos_kernel::types::EngineError;

#[test]
fn applies_all_21_zero_fk_tables_and_rejects_illegal_fsm_transitions() {
    let (store, _sink) = bootstrap_all(1_700_000_000_000);
    for table in [
        "platform_global_controls",
        "platform_plans",
        "platform_plan_coupons",
        "platform_mandates",
        "tenant_platform_subscriptions",
        "tenant_entitlement_overrides",
        "platform_usage_wallets",
        "platform_wallet_entries",
        "tenant_usage_periods",
        "platform_usage_events",
        "platform_cycles",
        "platform_invoice_counters",
        "platform_invoices",
        "platform_credit_notes",
        "platform_partners",
        "platform_fee_rules",
        "platform_fee_ledger_entries",
        "platform_lower_deduction_certs",
        "platform_payout_batches",
        "platform_revenue_snapshots",
        "platform_events",
        "platform_webhook_events",
    ] {
        assert!(store.table_exists(table), "missing table {table}");
    }

    assert!(validate_subscription_transition(
        PlatformSubscriptionState::Incomplete,
        PlatformSubscriptionState::Active
    )
    .is_ok());
    assert!(matches!(
        validate_subscription_transition(
            PlatformSubscriptionState::Canceled,
            PlatformSubscriptionState::Active
        ),
        Err(EngineError::InvalidStateTransition { .. })
    ));
    assert!(matches!(
        validate_cycle_transition(PlatformCycleStatus::Paid, PlatformCycleStatus::Retrying),
        Err(EngineError::InvalidStateTransition { .. })
    ));
    assert!(matches!(
        validate_mandate_transition(
            PlatformMandateStatus::Revoked,
            PlatformMandateStatus::Active
        ),
        Err(EngineError::InvalidStateTransition { .. })
    ));
    assert!(validate_payout_transition(
        PlatformPayoutStatus::Processing,
        PlatformPayoutStatus::Unresolved
    )
    .is_ok());
    assert!(matches!(
        validate_payout_transition(
            PlatformPayoutStatus::Paid,
            PlatformPayoutStatus::Failed
        ),
        Err(EngineError::InvalidStateTransition { .. })
    ));
    assert!(matches!(
        validate_rbi_policy_bounds(true, 18, 1_500_000),
        Err(EngineError::Validation { code: "INVALID_RBI_LEAD_HOURS", .. })
    ));

    // Repo SQLite round-trips: GlobalControls + gapless Rule 46(b) FY sequence
    let ts_2026_05 = 1_778_000_000_000_i64; // May 2026 -> FY 26-27
    let ctrl = block_on(PlatformBillingRepository::get_or_init_global_controls(&store, ts_2026_05))
        .expect("init global controls");
    assert_eq!(ctrl.default_sac_code, "998314");
    assert_eq!(ctrl.usd_inr_effective_rate_bps, 8500);

    let inv1 = block_on(PlatformCycleRepository::allocate_next_doc_number(
        &store,
        Some("27AABCS1234F1Z5"),
        "BIL",
        ts_2026_05,
        ts_2026_05,
    ))
    .expect("inv 1");
    let inv2 = block_on(PlatformCycleRepository::allocate_next_doc_number(
        &store,
        Some("27AABCS1234F1Z5"),
        "BIL",
        ts_2026_05,
        ts_2026_05,
    ))
    .expect("inv 2");
    assert_eq!(inv1, "BIL/26-27/0001");
    assert_eq!(inv2, "BIL/26-27/0002");
}
