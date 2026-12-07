//! Billing sweep orchestrator (`run_billing_sweep`):
//! Pass 1: RBI >=24h pre-debit notices + postpaid flex rollup
//! Pass 2: Orphan missing/deleted store auto-cancel, cancel-at-period-end, MIT vs AFA CIT dispatch
//! Pass 3: Grace exhaustion -> `Halted` & `Store` state sync.

use crate::models::{PlatformCycleStatus, PlatformSubscriptionState};
use crate::models_ops::PlatformSweepSummary;
use crate::repository::PlatformBillingRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{
    commit_pb_named_mutation, commit_pb_statements, guard_operator_write, make_audit_event,
};
use crate::service_lifecycle_init::sync_store_subscription_state;
use crate::service_sweep_renewals::{
    create_pre_debit_cycle_and_notify, dispatch_cycle_charge_or_fallback,
};
use crate::validators::validate_subscription_transition;
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{EngineError, LinearizableKey, RequestContext, ShopId};
use storeos_locking::LockCoordinator;

async fn is_store_missing_or_deleted(
    store_db: Option<&dyn SqlStore>,
    shop_id: &ShopId,
) -> Result<bool, EngineError> {
    let Some(sdb) = store_db else {
        return Ok(false);
    };
    let row = sdb
        .query_one_opt(
            "SELECT id FROM stores WHERE id = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![shop_id.into()],
        )
        .await?;
    Ok(row.is_none())
}

async fn run_sweep_unlocked(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<PlatformSweepSummary, EngineError> {
    let mut summary = PlatformSweepSummary {
        scanned: 0,
        pre_debit_notified: 0,
        mit_charged: 0,
        cit_fallback: 0,
        grace_entered: 0,
        halted: 0,
        orphaned_canceled: 0,
    };
    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;

    // Pass 1: Pre-debit notices >= 24h before renewal
    let pre_subs = PlatformSubscriptionRepository::list_due_pre_debit_subs(store, now_ms, 200).await?;
    for mut sub in pre_subs {
        summary.scanned += 1;
        if sub.cancel_at_period_end {
            continue;
        }
        if is_store_missing_or_deleted(store_db, &sub.shop_id).await? {
            let ver = sub.version;
            sub.state = PlatformSubscriptionState::Canceled;
            sub.canceled_at_ms = Some(now_ms);
            sub.cancel_reason = Some("STORE_MISSING_OR_DELETED".to_string());
            sub.updated_at_ms = now_ms;
            let stmt = PlatformSubscriptionRepository::update_subscription_stmt(&sub, ver)?;
            commit_pb_named_mutation(
                store, sink, ctx, vec![stmt], None,
                ("platform_billing.orphan_canceled", json!({ "shop_id": sub.shop_id })),
                now_ms,
            ).await?;
            summary.orphaned_canceled += 1;
            continue;
        }
        let idem = format!("pb_cyc:{}:{}", sub.id, sub.next_billing_at_ms);
        if PlatformCycleRepository::find_cycle_by_idempotency(store, &sub.shop_id, &idem)
            .await?
            .is_none()
        {
            let _ = create_pre_debit_cycle_and_notify(store, sink, ctx, &ctrl, &mut sub, now_ms).await?;
            summary.pre_debit_notified += 1;
        }
    }

    // Pass 2: Due billing subscriptions & retrying dunning cycles
    let due_subs = PlatformSubscriptionRepository::list_due_billing_subs(store, now_ms, 200).await?;
    for mut sub in due_subs {
        summary.scanned += 1;
        if is_store_missing_or_deleted(store_db, &sub.shop_id).await? {
            let ver = sub.version;
            sub.state = PlatformSubscriptionState::Canceled;
            sub.canceled_at_ms = Some(now_ms);
            sub.cancel_reason = Some("STORE_MISSING_OR_DELETED".to_string());
            sub.updated_at_ms = now_ms;
            let stmt = PlatformSubscriptionRepository::update_subscription_stmt(&sub, ver)?;
            commit_pb_named_mutation(
                store, sink, ctx, vec![stmt], None,
                ("platform_billing.orphan_canceled", json!({ "shop_id": sub.shop_id })),
                now_ms,
            ).await?;
            summary.orphaned_canceled += 1;
            continue;
        }

        if sub.cancel_at_period_end {
            let ver = sub.version;
            validate_subscription_transition(sub.state, PlatformSubscriptionState::Canceled)?;
            sub.state = PlatformSubscriptionState::Canceled;
            sub.canceled_at_ms = Some(now_ms);
            sub.updated_at_ms = now_ms;
            let stmt = PlatformSubscriptionRepository::update_subscription_stmt(&sub, ver)?;
            commit_pb_named_mutation(
                store, sink, ctx, vec![stmt], None,
                ("platform_billing.period_end_canceled", json!({ "shop_id": sub.shop_id })),
                now_ms,
            ).await?;
            sync_store_subscription_state(store_db, sink, ctx, &sub.shop_id, PlatformSubscriptionState::Canceled, now_ms).await?;
            continue;
        }

        let idem = format!("pb_cyc:{}:{}", sub.id, sub.next_billing_at_ms);
        let cyc_opt = if sub.state == PlatformSubscriptionState::PastDueGrace {
            PlatformCycleRepository::find_latest_cycle_for_sub(store, &sub.shop_id, &sub.id).await?
        } else {
            PlatformCycleRepository::find_cycle_by_idempotency(store, &sub.shop_id, &idem).await?
        };

        let mut cyc = match cyc_opt {
            Some(c) => c,
            None => {
                let c = create_pre_debit_cycle_and_notify(store, sink, ctx, &ctrl, &mut sub, now_ms).await?;
                let require_rbi = sub
                    .plan_snapshot
                    .require_rbi_pre_debit
                    .unwrap_or(ctrl.default_require_rbi_pre_debit);
                if require_rbi && c.total_due_minor.0 > 0 {
                    summary.pre_debit_notified += 1;
                    continue;
                }
                sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, &sub.shop_id)
                    .await?
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "tenant_platform_subscription".into(),
                        id: sub.shop_id.to_string(),
                    })?;
                c
            }
        };

        if matches!(
            cyc.status,
            PlatformCycleStatus::Scheduled
                | PlatformCycleStatus::PreDebitNotified
                | PlatformCycleStatus::Retrying
        ) {
            dispatch_cycle_charge_or_fallback(
                store,
                store_db,
                sink,
                ctx,
                &ctrl,
                &mut sub,
                &mut cyc,
                now_ms,
                &mut summary,
            )
            .await?;
        }
    }

    // Pass 3: Grace expiration -> Halted
    let expired = PlatformSubscriptionRepository::list_expired_grace_subs(store, now_ms, 200).await?;
    for mut sub in expired {
        summary.scanned += 1;
        let ver = sub.version;
        validate_subscription_transition(sub.state, PlatformSubscriptionState::Halted)?;
        sub.state = PlatformSubscriptionState::Halted;
        sub.halted_at_ms = Some(now_ms);
        sub.halt_reason = Some("GRACE_EXPIRED".to_string());
        sub.next_retry_at_ms = None;
        sub.updated_at_ms = now_ms;
        let stmt = PlatformSubscriptionRepository::update_subscription_stmt(&sub, ver)?;
        let audit = make_audit_event(
            ctx,
            &sub.shop_id,
            "platform_subscription.halted",
            "Grace period expired; store halted",
            json!({ "shop_id": sub.shop_id, "reason": "GRACE_EXPIRED" }),
            now_ms,
        );
        commit_pb_statements(
            store,
            sink,
            ctx,
            vec![stmt],
            Some(audit),
            PlatformBillingEvent::TenantHalted {
                subscription_id: sub.id.clone(),
                reason: "GRACE_EXPIRED".to_string(),
            },
            now_ms,
        )
        .await?;
        sync_store_subscription_state(store_db, sink, ctx, &sub.shop_id, PlatformSubscriptionState::Halted, now_ms).await?;
        summary.halted += 1;
    }

    Ok(summary)
}

pub async fn run_billing_sweep(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    lock_coord: Option<&LockCoordinator>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<PlatformSweepSummary, EngineError> {
    guard_operator_write(ctx, "platform_cycle", "update")?;
    if let Some(coord) = lock_coord {
        coord
            .execute_with_keys(&[LinearizableKey::PlatformBillingSweepLease], 60, |_| {
                run_sweep_unlocked(store, store_db, sink, ctx, now_ms)
            })
            .await
    } else {
        run_sweep_unlocked(store, store_db, sink, ctx, now_ms).await
    }
}
