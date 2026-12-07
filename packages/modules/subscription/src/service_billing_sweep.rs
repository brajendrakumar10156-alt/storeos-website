//! Lock-Guarded Billing Sweep Orchestrator & Maintenance Passes 1-3 (`service_billing_sweep.rs`):
//! 1) Auto-resume expired pauses
//! 2) Scheduled pause, EndOfTerm cancel & max-cycles term completion (BEFORE RBI notice / debit!)
//! 3) Dunning grace exhaustion (`EXPIRED` / `UNPAID`)

use crate::decoders::decode_subscription_row;
use crate::engine_schedule::resolve_next_billing_window;
use crate::models::{CustomerSubscriptionDto, SubscriptionStatus};
use crate::models_ops::SweepReportDto;
use crate::repository::{opt_i64_sql, SubscriptionRepository};
use crate::service::{build_event_dto, guard_sub_write, insert_occ_guarded_event_stmt};
use crate::service_billing_sweep_renewals::{
    process_due_dunning_retries, process_due_renewals, send_rbi_pre_debit_notices,
};
use serde_json::{json, Map};
use std::rc::Rc;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{EngineError, LinearizableKey, RequestContext, ShopId};
use storeos_locking::LockCoordinator;
use storeos_mod_common::{commit_with_outbox, is_storefront_actor, row_typed_id, OutboxMutation};

pub async fn run_billing_sweep(
    store: &dyn SqlStore,
    locks: Rc<dyn LinearizableLock>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    invoice_prefix: &str,
    now_ms: i64,
) -> Result<SweepReportDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "run_billing_sweep".into() });
    }
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let coord = LockCoordinator::new(locks.clone());
    coord
        .execute_with_keys(
            &[LinearizableKey::SubscriptionSweepLease { shop_id: ctx.shop_id.clone() }],
            60,
            |_| async {
                let mut report = SweepReportDto::default();
                auto_resume_paused_subs(store, sink, ctx, now_ms, &mut report).await?;
                stop_or_complete_scheduled_subs(store, sink, ctx, now_ms, &mut report).await?;
                expire_grace_exhausted_subs(store, sink, ctx, now_ms, &mut report).await?;
                process_due_dunning_retries(store, locks.clone(), sink, ctx, now_ms, &mut report).await?;
                send_rbi_pre_debit_notices(store, sink, ctx, invoice_prefix, now_ms, &mut report).await?;
                process_due_renewals(store, locks.clone(), sink, ctx, invoice_prefix, now_ms, &mut report).await?;
                Ok(report)
            },
        )
        .await
}

pub(crate) async fn load_subs_by_query(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    sql: &str,
    params: Vec<storeos_kernel::db::SqlValue>,
) -> Result<Vec<CustomerSubscriptionDto>, EngineError> {
    let rows = store.query_all(sql, params).await?;
    let mut out = Vec::with_capacity(rows.rows.len());
    for r in &rows.rows {
        let sid = row_typed_id::<storeos_kernel::types::ids_subscription::SubscriptionTag>(r, "id")?;
        let items = SubscriptionRepository::list_subscription_items(store, shop_id, &sid).await?;
        out.push(decode_subscription_row(r, items)?);
    }
    Ok(out)
}

async fn auto_resume_paused_subs(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    now_ms: i64, report: &mut SweepReportDto,
) -> Result<(), EngineError> {
    let subs = load_subs_by_query(
        store,
        &ctx.shop_id,
        "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND status = 'PAUSED' AND pause_expires_at_ms IS NOT NULL AND pause_expires_at_ms <= ? AND deleted_at_ms IS NULL LIMIT 100",
        vec![(&ctx.shop_id).into(), now_ms.into()],
    )
    .await?;
    for sub in subs {
        let Some(plan) = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id).await? else {
            continue;
        };
        let (p_start, p_end, pre_debit) = resolve_next_billing_window(
            sub.anchor_day, now_ms, sub.timezone_offset_secs, plan.billing_interval,
            plan.interval_count, plan.follow_calendar_months, plan.require_rbi_pre_debit_notice,
            plan.pre_debit_lead_hours,
        )?;
        let audit = build_event_dto(ctx, &sub.id, None, "subscription.auto_resumed", "Auto-resumed after pause expiry", Map::new(), now_ms);
        let stmts = vec![
            SqlStmt::new(
                "UPDATE customer_subscriptions SET status = 'ACTIVE', paused_at_ms = NULL, pause_scheduled_at_ms = NULL, pause_expires_at_ms = NULL, current_period_start_ms = ?, current_period_end_ms = ?, next_billing_at_ms = ?, pre_debit_notify_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![p_start.into(), p_end.into(), p_end.into(), opt_i64_sql(pre_debit), now_ms.into(), (&sub.id).into(), (&ctx.shop_id).into(), sub.version.into()],
            ),
            insert_occ_guarded_event_stmt(&audit)?,
        ];
        let ev = DomainEvent::SubscriptionResumed { shop_id: ctx.shop_id.clone(), subscription_id: sub.id, next_billing_at_ms: p_end };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
        report.pause_resumed_count += 1;
    }
    Ok(())
}

async fn stop_or_complete_scheduled_subs(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    now_ms: i64, report: &mut SweepReportDto,
) -> Result<(), EngineError> {
    // Scheduled Pauses due now
    let pause_subs = load_subs_by_query(
        store,
        &ctx.shop_id,
        "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND status IN ('TRIALING', 'ACTIVE') AND pause_scheduled_at_ms IS NOT NULL AND pause_scheduled_at_ms <= ? AND deleted_at_ms IS NULL LIMIT 100",
        vec![(&ctx.shop_id).into(), now_ms.into()],
    )
    .await?;
    for sub in pause_subs {
        let audit = build_event_dto(ctx, &sub.id, None, "subscription.scheduled_paused", "Applied scheduled pause", Map::new(), now_ms);
        let stmts = vec![
            SqlStmt::new(
                "UPDATE customer_subscriptions SET status = 'PAUSED', paused_at_ms = ?, pause_scheduled_at_ms = NULL, pre_debit_notify_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![now_ms.into(), now_ms.into(), (&sub.id).into(), (&ctx.shop_id).into(), sub.version.into()],
            ),
            insert_occ_guarded_event_stmt(&audit)?,
        ];
        let ev = DomainEvent::SubscriptionPaused { shop_id: ctx.shop_id.clone(), subscription_id: sub.id };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
        report.scheduled_stopped_or_paused_count += 1;
    }

    // Scheduled / EndOfTerm Cancellations due now (BEFORE pre-debit or renewal charge!)
    let cancel_subs = load_subs_by_query(
        store,
        &ctx.shop_id,
        "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND status IN ('TRIALING', 'ACTIVE', 'PAUSED', 'PAST_DUE') AND (cancel_at_period_end = 1 OR cancel_scheduled_at_ms IS NOT NULL) AND COALESCE(cancel_scheduled_at_ms, current_period_end_ms) <= ? AND deleted_at_ms IS NULL LIMIT 100",
        vec![(&ctx.shop_id).into(), now_ms.into()],
    )
    .await?;
    for sub in cancel_subs {
        let audit = build_event_dto(ctx, &sub.id, None, "subscription.scheduled_canceled", "Applied EndOfTerm cancellation", Map::new(), now_ms);
        let stmts = vec![
            SqlStmt::new(
                "UPDATE customer_subscriptions SET status = 'CANCELED', canceled_at_ms = ?, cancel_at_period_end = 0, cancel_scheduled_at_ms = NULL, pre_debit_notify_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![now_ms.into(), now_ms.into(), (&sub.id).into(), (&ctx.shop_id).into(), sub.version.into()],
            ),
            insert_occ_guarded_event_stmt(&audit)?,
        ];
        let ev = DomainEvent::SubscriptionCanceled { shop_id: ctx.shop_id.clone(), subscription_id: sub.id, immediate: false };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
        report.scheduled_stopped_or_paused_count += 1;
    }

    // Max-cycles term completion
    let active_due = load_subs_by_query(
        store,
        &ctx.shop_id,
        "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND status = 'ACTIVE' AND next_billing_at_ms <= ? AND deleted_at_ms IS NULL LIMIT 100",
        vec![(&ctx.shop_id).into(), now_ms.into()],
    )
    .await?;
    for sub in active_due {
        let Some(plan) = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id).await? else {
            continue;
        };
        if let Some(max_c) = plan.max_cycles
            && sub.completed_cycles >= max_c
        {
            let audit = build_event_dto(ctx, &sub.id, None, "subscription.completed", "Reached max_cycles term limit", Map::new(), now_ms);
            let stmts = vec![
                SqlStmt::new(
                    "UPDATE customer_subscriptions SET status = 'COMPLETED', pre_debit_notify_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                    vec![now_ms.into(), (&sub.id).into(), (&ctx.shop_id).into(), sub.version.into()],
                ),
                insert_occ_guarded_event_stmt(&audit)?,
            ];
            let mutation = OutboxMutation::named("subscription.completed", json!({ "shop_id": ctx.shop_id, "subscription_id": sub.id }));
            commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
            report.completed_term_count += 1;
        }
    }
    Ok(())
}

async fn expire_grace_exhausted_subs(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    now_ms: i64, report: &mut SweepReportDto,
) -> Result<(), EngineError> {
    let subs = load_subs_by_query(
        store,
        &ctx.shop_id,
        "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND status = 'PAST_DUE' AND grace_ends_at_ms IS NOT NULL AND grace_ends_at_ms <= ? AND deleted_at_ms IS NULL LIMIT 100",
        vec![(&ctx.shop_id).into(), now_ms.into()],
    )
    .await?;
    for sub in subs {
        let Some(plan) = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id).await? else {
            continue;
        };
        let next_st = if plan.cancel_after_grace { SubscriptionStatus::Expired } else { SubscriptionStatus::Unpaid };
        let audit = build_event_dto(ctx, &sub.id, None, "subscription.grace_exhausted", "Grace period elapsed", Map::new(), now_ms);
        let stmts = vec![
            SqlStmt::new(
                "UPDATE customer_subscriptions SET status = ?, pre_debit_notify_at_ms = NULL, next_retry_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![next_st.as_str().into(), now_ms.into(), (&sub.id).into(), (&ctx.shop_id).into(), sub.version.into()],
            ),
            insert_occ_guarded_event_stmt(&audit)?,
            SqlStmt::new(
                "UPDATE subscription_cycles SET status = 'FAILED', next_retry_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND subscription_id = ? AND status = 'RETRYING'",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&sub.id).into()],
            ),
        ];
        let ev = DomainEvent::SubscriptionExpired { shop_id: ctx.shop_id.clone(), subscription_id: sub.id, reason: "GRACE_EXHAUSTED".into() };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
        report.expired_or_unpaid_count += 1;
    }
    Ok(())
}
