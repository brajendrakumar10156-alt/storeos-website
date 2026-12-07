//! TDD Suite for Task 4: GST subscription invoice math, odd-paisa split,
//! atomic FY invoice counter, and 12-month calendar heatmap (`storeos-subscription`).
#![allow(clippy::expect_used)]

use crate::engine_schedule::{build_12_month_heatmap, count_due_cycles_capped, resolve_next_billing_window};
use crate::engine_tax_invoice::{compute_subscription_bill, format_subscription_invoice_number};
use crate::migrations::apply_migrations;
use crate::models::{
    CustomerSubscriptionDto, PlanItemKind, PlanKind, SubscriptionItemDto, SubscriptionPlanDto,
    SubscriptionStatus, InvoiceTiming,
};
use crate::models_ops::HeatmapStatus;
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::test_sqlite::SqliteTestStore;
use chrono::{FixedOffset, TimeZone};
use futures::executor::block_on;
use serde_json::Map;
use storeos_kernel::types::{
    CurrencyCode, CustomerId, Paise, ShopId, SubscriptionId, SubscriptionItemId, SubscriptionPlanId,
};
use storeos_mod_common::{AnchorDayPolicy, BillingInterval, IST_OFFSET_SECS};

fn ist(y: i32, m: u32, d: u32) -> i64 {
    FixedOffset::east_opt(IST_OFFSET_SECS)
        .expect("ist")
        .with_ymd_and_hms(y, m, d, 10, 0, 0)
        .single()
        .expect("dt")
        .timestamp_millis()
}

fn sample_item(unit_minor: i64, qty: u32, gst_bps: u32) -> SubscriptionItemDto {
    SubscriptionItemDto {
        id: SubscriptionItemId::new(),
        shop_id: ShopId::new(),
        subscription_id: SubscriptionId::new(),
        plan_item_id: None,
        item_kind: PlanItemKind::BaseItem,
        product_id: None,
        variant_id: None,
        title: "Specialty Roast Box".to_string(),
        hsn_sac_code: "090121".to_string(),
        is_service: false,
        qty,
        unit_amount_minor: Paise(unit_minor),
        gst_rate_bps: gst_bps,
        is_active: true,
    }
}

#[test]
fn subscription_gst_intrastate_odd_paisa_interstate_and_non_gst_work() {
    // Intrastate odd paisa GST check: exclusive 101 paise @ 18% = 18.18 -> 18 paise total tax,
    // wait: 105 paise @ 10% = 10.5 -> 11 paise odd tax => CGST=5, SGST=5, round_off=1!
    let intra = compute_subscription_bill(
        &[sample_item(105, 1, 1000)],
        0,
        false,
        "27",
        "27",
        false,
        0,
        Paise::ZERO,
    )
    .expect("intra");
    assert_eq!(intra.cgst_minor, intra.sgst_minor);
    assert_eq!(intra.cgst_minor.0, 5);
    assert_eq!(intra.round_off_minor, 1);
    assert_eq!(intra.igst_minor, Paise::ZERO);
    assert_eq!(intra.total_due_minor, Paise(116));

    // Interstate with 10% Subscribe & Save + credit carry-forward
    let inter = compute_subscription_bill(
        &[sample_item(100_000, 1, 1800)],
        1_000,
        true,
        "27",
        "29",
        false,
        0,
        Paise(30_000),
    )
    .expect("inter");
    assert_eq!(inter.discount_minor, Paise(10_000));
    assert_eq!(inter.invoice_total_minor, Paise(90_000));
    assert_eq!(inter.igst_minor.0 + inter.taxable_minor.0, 90_000);
    assert_eq!(inter.cgst_minor, Paise::ZERO);
    assert_eq!(inter.proration_credit_applied_minor, Paise(30_000));
    assert_eq!(inter.total_due_minor, Paise(60_000));

    // Non-GST merchant bill of supply fallback
    let zero = compute_subscription_bill(
        &[sample_item(50_000, 2, 1800)],
        0,
        true,
        "27",
        "29",
        true,
        0,
        Paise::ZERO,
    )
    .expect("zero gst");
    assert_eq!(zero.supply_type, "ZERO_TAX");
    assert_eq!(zero.igst_minor, Paise::ZERO);
    assert_eq!(zero.total_due_minor, Paise(100_000));
}

#[test]
fn invoice_counter_atomic_increment_and_12_month_heatmap_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("mig");
    let shop = ShopId::new();
    let ts = ist(2026, 4, 15);
    let n1 = block_on(SubscriptionCycleRepository::allocate_next_invoice_number(
        &store, &shop, "SUB", ts, IST_OFFSET_SECS, 2_000,
    ))
    .expect("seq1");
    let n2 = block_on(SubscriptionCycleRepository::allocate_next_invoice_number(
        &store, &shop, "SUB", ts, IST_OFFSET_SECS, 3_000,
    ))
    .expect("seq2");
    assert_eq!(n1, format_subscription_invoice_number("SUB", "26-27", 1));
    assert_eq!(n2, format_subscription_invoice_number("SUB", "26-27", 2));

    let (p_start, p_end, pre_debit) = resolve_next_billing_window(
        15, ts, IST_OFFSET_SECS, BillingInterval::Month, 1, false, true, 26,
    )
    .expect("win");
    assert_eq!(p_start, ts);
    assert_eq!(p_end, ist(2026, 5, 15));
    assert_eq!(pre_debit, Some(p_end - 26 * 3_600_000));
    assert_eq!(count_due_cycles_capped(ts, ts + 86_400_000, 1), 1);

    let sub_id = SubscriptionId::new();
    let plan_id = SubscriptionPlanId::new();
    let plan = SubscriptionPlanDto {
        id: plan_id.clone(),
        shop_id: shop.clone(),
        slug: "coffee".into(),
        name: "Coffee".into(),
        description: None,
        plan_kind: PlanKind::Plan,
        is_active: true,
        is_public: true,
        billing_interval: BillingInterval::Month,
        interval_count: 1,
        follow_calendar_months: false,
        anchor_day_policy: AnchorDayPolicy::SubscriptionStart,
        custom_anchor_day: None,
        invoice_timing: InvoiceTiming::BeginningOfPeriod,
        days_before_start: 0,
        is_prepaid: true,
        currency_code: CurrencyCode::INR,
        base_amount_minor: Paise(50_000),
        setup_fee_minor: Paise::ZERO,
        trial_days: 0,
        trial_requires_mandate: false,
        subscribe_discount_bps: 0,
        min_cycles: 0,
        max_cycles: Some(6),
        primary_product_id: None,
        primary_variant_id: None,
        hsn_sac_code: "998314".into(),
        is_service: true,
        gst_rate_bps: 1800,
        tax_inclusive: true,
        max_dunning_attempts: 3,
        grace_period_days: 7,
        days_until_due: 0,
        cancel_after_grace: true,
        late_fee_bps: 0,
        require_rbi_pre_debit_notice: true,
        pre_debit_lead_hours: 26,
        auto_debit_afa_limit_minor: Paise(1_500_000),
        max_late_catchup_cycles: 1,
        pause_max_days: 90,
        allow_buyer_pause: true,
        allow_buyer_skip: true,
        allow_buyer_plan_switch: true,
        items: vec![],
        metadata: Map::new(),
        version: 1,
        created_at_ms: ts,
        updated_at_ms: ts,
    };
    let sub = CustomerSubscriptionDto {
        id: sub_id,
        shop_id: shop,
        customer_id: CustomerId::new(),
        plan_id,
        mandate_id: None,
        merchant_reference_id: None,
        status: SubscriptionStatus::Active,
        timezone: "Asia/Kolkata".into(),
        timezone_offset_secs: IST_OFFSET_SECS,
        anchor_day: 15,
        anchor_month: 4,
        started_at_ms: ts,
        trial_starts_at_ms: None,
        trial_ends_at_ms: None,
        current_period_start_ms: p_start,
        current_period_end_ms: p_end,
        next_billing_at_ms: p_end,
        pre_debit_notify_at_ms: pre_debit,
        last_billed_at_ms: Some(ts),
        pause_scheduled_at_ms: None,
        paused_at_ms: None,
        pause_expires_at_ms: None,
        cancel_at_period_end: false,
        cancel_scheduled_at_ms: None,
        canceled_at_ms: None,
        cancel_reason: None,
        completed_cycles: 1,
        skipped_cycles: 0,
        currency_code: CurrencyCode::INR,
        recurring_subtotal_minor: Paise(50_000),
        discount_bps: 0,
        discount_minor: Paise::ZERO,
        credit_balance_minor: Paise::ZERO,
        tax_inclusive: true,
        seller_state_code: "27".into(),
        buyer_state_code: "27".into(),
        buyer_gstin: None,
        dunning_attempt: 0,
        max_dunning_attempts: 3,
        past_due_since_ms: None,
        grace_ends_at_ms: None,
        next_retry_at_ms: None,
        last_error_code: None,
        last_error_message: None,
        items: vec![sample_item(50_000, 1, 1800)],
        metadata: Map::new(),
        version: 1,
        created_at_ms: ts,
        updated_at_ms: ts,
    };
    let heatmap = build_12_month_heatmap(&sub, &plan, &[], ts).expect("heatmap");
    assert_eq!(heatmap.len(), 5); // max_cycles = 6, already completed 1 -> 5 remaining!
    assert!(matches!(heatmap.first().map(|h| h.status), Some(HeatmapStatus::Planned)));
}
