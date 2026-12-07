//! Dynamic SaaS Unit Economics (`capture_daily_revenue_snapshot`: MRR, ARR, ARPU, Churn & Breakdown).

use crate::engine_analytics::{compute_ist_day_key, normalize_recurring_to_monthly_minor};
use crate::models::PlatformSubscriptionState;
use crate::models_ops::PlatformRevenueSnapshotDto;
use crate::repository_payouts::PlatformPayoutRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{commit_pb_named_mutation, guard_operator_write};
use serde_json::json;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise, RequestContext};

pub async fn capture_daily_revenue_snapshot(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    currency_code: CurrencyCode,
    now_ms: i64,
) -> Result<PlatformRevenueSnapshotDto, EngineError> {
    guard_operator_write(ctx, "platform_controls", "update")?;
    let subs = PlatformSubscriptionRepository::list_all_subscriptions(store, 10_000).await?;

    let mut total_tenants: u64 = 0;
    let mut trial_tenants: u64 = 0;
    let mut active_paid_tenants: u64 = 0;
    let mut active_free_tenants: u64 = 0;
    let mut past_due_tenants: u64 = 0;
    let mut halted_tenants: u64 = 0;
    let mut mrr_sum: i64 = 0;
    let mut plan_breakdown: BTreeMap<String, u64> = BTreeMap::new();

    for sub in &subs {
        total_tenants += 1;
        let count_slot = plan_breakdown.entry(sub.plan_key.clone()).or_insert(0);
        *count_slot += 1;
        match sub.state {
            PlatformSubscriptionState::Trial => trial_tenants += 1,
            PlatformSubscriptionState::PastDueGrace => past_due_tenants += 1,
            PlatformSubscriptionState::Halted => halted_tenants += 1,
            PlatformSubscriptionState::Active => {
                if sub.contracted_price_minor.0 <= 0 {
                    active_free_tenants += 1;
                } else {
                    active_paid_tenants += 1;
                    if sub.currency_code == currency_code {
                        let m = normalize_recurring_to_monthly_minor(
                            sub.contracted_price_minor,
                            sub.billing_interval,
                            sub.interval_count,
                        )?;
                        mrr_sum = mrr_sum.checked_add(m.0).ok_or(EngineError::MathOverflow)?;
                    }
                }
            }
            PlatformSubscriptionState::Incomplete | PlatformSubscriptionState::Canceled => {}
        }
    }

    let arr_minor = mrr_sum.checked_mul(12).ok_or(EngineError::MathOverflow)?;
    let arpu_minor = if active_paid_tenants > 0 {
        mrr_sum / i64::try_from(active_paid_tenants).map_err(|_| EngineError::MathOverflow)?
    } else {
        0
    };

    let (gmv_fees, creator_shares) =
        PlatformPayoutRepository::aggregate_ledger_totals(store, currency_code).await?;
    let tds_withheld = PlatformPayoutRepository::sum_paid_payout_tds(store, currency_code).await?;
    let overage_rev =
        PlatformPayoutRepository::sum_current_period_overage_rev(store, currency_code).await?;
    let day_key = compute_ist_day_key(now_ms)?;

    let snap = PlatformRevenueSnapshotDto {
        day_key: day_key.clone(),
        currency_code,
        total_tenants,
        trial_tenants,
        active_paid_tenants,
        active_free_tenants,
        past_due_tenants,
        halted_tenants,
        mrr_minor: Paise(mrr_sum),
        arr_minor: Paise(arr_minor),
        arpu_minor: Paise(arpu_minor),
        overage_rev_minor: Paise(overage_rev),
        gmv_fee_rev_minor: Paise(gmv_fees),
        creator_rev_share_minor: Paise(creator_shares),
        tds_withheld_minor: Paise(tds_withheld),
        plan_breakdown,
        computed_at_ms: now_ms,
    };

    let stmt = PlatformPayoutRepository::upsert_revenue_snapshot_stmt(&snap)?;
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        None,
        ("platform_billing.revenue_snapshot_captured", json!({ "day_key": day_key, "mrr_minor": mrr_sum })),
        now_ms,
    )
    .await?;
    Ok(snap)
}
