//! Pause, Resume, Skip Cycle, Cancellation, Queries & 12-Month Heatmap (`service_lifecycle_actions.rs`).

use crate::engine_schedule::{build_12_month_heatmap, resolve_next_billing_window};
use crate::inputs::{CancelSubscriptionInput, PauseSubscriptionInput, SubscriptionFilter};
use crate::models::{CustomerSubscriptionDto, SubscriptionStatus};
use crate::models_ops::{
    BillingHeatmapCellDto, CancelOption, PauseOption, SubscriptionCycleDto, SubscriptionEventDto,
    SubscriptionInvoiceDto,
};
use crate::repository::{opt_i64_sql, opt_str_sql, SubscriptionRepository};
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service::{
    assert_sub_customer_scope, build_event_dto, guard_sub_read, guard_sub_write,
    insert_occ_guarded_event_stmt,
};
use crate::validators::{validate_non_negative_epoch_ms, validate_subscription_transition};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, PaginatedResponse, RequestContext, SubscriptionId};
use storeos_mod_common::billing_math::DAY_MS;
use storeos_mod_common::{commit_with_outbox, is_storefront_actor, OutboxMutation};

pub async fn retrieve_subscription(
    store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
) -> Result<CustomerSubscriptionDto, EngineError> {
    guard_sub_read(ctx, "store_subscription", "subscription", "read")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "retrieve_subscription")?;
    Ok(sub)
}

pub async fn list_subscriptions(
    store: &dyn SqlStore, ctx: &RequestContext, filter: &SubscriptionFilter,
) -> Result<PaginatedResponse<CustomerSubscriptionDto>, EngineError> {
    guard_sub_read(ctx, "store_subscription", "subscription", "read")?;
    let mut scoped = filter.clone();
    if is_storefront_actor(&ctx.actor) {
        let auth_cid = ctx.actor.customer_id().ok_or_else(|| EngineError::Forbidden {
            resource: "subscription".into(),
            operation: "authenticated_customer_required".into(),
        })?;
        if scoped.customer_id.as_ref().is_some_and(|c| c != auth_cid) {
            return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "customer_idor".into() });
        }
        scoped.customer_id = Some(auth_cid.clone());
    }
    SubscriptionRepository::list_subscriptions(store, &ctx.shop_id, &scoped).await
}

pub async fn pause_subscription(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub_id: &SubscriptionId, input: PauseSubscriptionInput, now_ms: i64,
) -> Result<CustomerSubscriptionDto, EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "pause_subscription")?;
    if sub.version != input.expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;
    if is_storefront_actor(&ctx.actor) && !plan.allow_buyer_pause {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "buyer_pause_disabled".into() });
    }
    validate_subscription_transition(sub.status, SubscriptionStatus::Paused)?;

    let max_pause_end = now_ms + i64::from(plan.pause_max_days) * DAY_MS;
    if let Some(exp) = input.auto_resume_at_ms {
        let _ = validate_non_negative_epoch_ms(exp, "auto_resume_at_ms")?;
        if exp <= now_ms || exp > max_pause_end {
            return Err(EngineError::Validation {
                code: "INVALID_PAUSE_DURATION",
                message: format!("auto_resume_at_ms must be within 1..={} days", plan.pause_max_days),
            });
        }
    }

    let (next_status, paused_at, pause_sched, pre_debit_opt) = match input.pause_option {
        PauseOption::Immediately => (SubscriptionStatus::Paused, Some(now_ms), None, None),
        PauseOption::EndOfTerm => (sub.status, None, Some(sub.current_period_end_ms), sub.pre_debit_notify_at_ms),
        PauseOption::SpecificDate => {
            let at = input.pause_at_ms.ok_or_else(|| EngineError::Validation {
                code: "PAUSE_AT_REQUIRED", message: "pause_at_ms required for SpecificDate pause".into(),
            })?;
            let _ = validate_non_negative_epoch_ms(at, "pause_at_ms")?;
            (sub.status, None, Some(at), sub.pre_debit_notify_at_ms)
        }
    };

    let audit = build_event_dto(
        ctx, sub_id, None, "subscription.pause_updated",
        "Subscription paused or scheduled for pause",
        Map::from_iter([("reason".into(), json!(input.reason))]), now_ms,
    );
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET status = ?, paused_at_ms = ?, pause_scheduled_at_ms = ?, pause_expires_at_ms = ?, pre_debit_notify_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                next_status.as_str().into(), opt_i64_sql(paused_at), opt_i64_sql(pause_sched),
                opt_i64_sql(input.auto_resume_at_ms), opt_i64_sql(pre_debit_opt), now_ms.into(),
                sub_id.into(), (&ctx.shop_id).into(), input.expected_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
    ];
    let ev = DomainEvent::SubscriptionPaused { shop_id: ctx.shop_id.clone(), subscription_id: sub_id.clone() };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
    SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })
}

pub async fn resume_subscription(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub_id: &SubscriptionId, expected_version: i64, now_ms: i64,
) -> Result<CustomerSubscriptionDto, EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "resume_subscription")?;
    if sub.version != expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    validate_subscription_transition(sub.status, SubscriptionStatus::Active)?;
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;

    let (p_start, p_end, pre_debit) = resolve_next_billing_window(
        sub.anchor_day, now_ms, sub.timezone_offset_secs, plan.billing_interval,
        plan.interval_count, plan.follow_calendar_months, plan.require_rbi_pre_debit_notice,
        plan.pre_debit_lead_hours,
    )?;

    let audit = build_event_dto(
        ctx, sub_id, None, "subscription.resumed",
        "Subscription resumed cleanly", Map::new(), now_ms,
    );
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET status = 'ACTIVE', paused_at_ms = NULL, pause_scheduled_at_ms = NULL, pause_expires_at_ms = NULL, current_period_start_ms = ?, current_period_end_ms = ?, next_billing_at_ms = ?, pre_debit_notify_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                p_start.into(), p_end.into(), p_end.into(), opt_i64_sql(pre_debit), now_ms.into(),
                sub_id.into(), (&ctx.shop_id).into(), expected_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
    ];
    let ev = DomainEvent::SubscriptionResumed {
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub_id.clone(),
        next_billing_at_ms: p_end,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
    SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })
}

pub async fn skip_next_cycle(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub_id: &SubscriptionId, expected_version: i64, now_ms: i64,
) -> Result<CustomerSubscriptionDto, EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "skip_next_cycle")?;
    if sub.version != expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    if sub.status != SubscriptionStatus::Active {
        return Err(EngineError::InvalidStateTransition {
            entity: "customer_subscription", from: sub.status.as_str().into(), to: "SKIP_NEXT_CYCLE".into(),
        });
    }
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;
    if is_storefront_actor(&ctx.actor) && !plan.allow_buyer_skip {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "buyer_skip_disabled".into() });
    }

    let (_, new_next_billing, new_pre_debit) = resolve_next_billing_window(
        sub.anchor_day, sub.next_billing_at_ms, sub.timezone_offset_secs, plan.billing_interval,
        plan.interval_count, plan.follow_calendar_months, plan.require_rbi_pre_debit_notice,
        plan.pre_debit_lead_hours,
    )?;

    let audit = build_event_dto(
        ctx, sub_id, None, "subscription.cycle_skipped",
        "Next renewal cycle skipped",
        Map::from_iter([("next_billing_at_ms".into(), json!(new_next_billing))]), now_ms,
    );
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET skipped_cycles = skipped_cycles + 1, next_billing_at_ms = ?, pre_debit_notify_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                new_next_billing.into(), opt_i64_sql(new_pre_debit), now_ms.into(),
                sub_id.into(), (&ctx.shop_id).into(), expected_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
    ];
    let mutation = OutboxMutation::named(
        "subscription.cycle_skipped",
        json!({ "shop_id": ctx.shop_id, "subscription_id": sub_id, "next_billing_at_ms": new_next_billing }),
    );
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })
}

pub async fn cancel_subscription(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub_id: &SubscriptionId, input: CancelSubscriptionInput, now_ms: i64,
) -> Result<CustomerSubscriptionDto, EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "cancel_subscription")?;
    if sub.version != input.expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    let is_storefront = is_storefront_actor(&ctx.actor);
    if is_storefront && input.force_merchant_override {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "merchant_override_denied".into() });
    }
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;
    validate_subscription_transition(sub.status, SubscriptionStatus::Canceled)?;

    if input.cancel_option == CancelOption::Immediately
        && plan.min_cycles > 0
        && sub.completed_cycles < plan.min_cycles
        && (is_storefront || !input.force_merchant_override)
    {
        return Err(EngineError::Validation {
            code: "MIN_CYCLES_LOCKED",
            message: format!("Subscription requires at least {} completed cycles before immediate cancellation", plan.min_cycles),
        });
    }

    let (immediate, next_status, c_eot, c_sched, canceled_at, pre_debit_opt) = match input.cancel_option {
        CancelOption::Immediately => (true, SubscriptionStatus::Canceled, false, None, Some(now_ms), None),
        CancelOption::EndOfTerm => (false, sub.status, true, Some(sub.current_period_end_ms), None, None),
        CancelOption::SpecificDate => {
            let at = input.cancel_at_ms.ok_or_else(|| EngineError::Validation {
                code: "CANCEL_AT_REQUIRED", message: "cancel_at_ms required for SpecificDate cancel".into(),
            })?;
            let _ = validate_non_negative_epoch_ms(at, "cancel_at_ms")?;
            (false, sub.status, false, Some(at), None, None)
        }
    };
    let clean_reason = input.reason.map(|r| r.trim().chars().take(240).collect::<String>());
    let audit = build_event_dto(
        ctx, sub_id, None, "subscription.canceled",
        if immediate { "Subscription canceled immediately" } else { "Subscription scheduled for cancellation" },
        Map::from_iter([("immediate".into(), json!(immediate))]), now_ms,
    );
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET status = ?, cancel_at_period_end = ?, cancel_scheduled_at_ms = ?, canceled_at_ms = ?, cancel_reason = ?, pre_debit_notify_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                next_status.as_str().into(), c_eot.into(), opt_i64_sql(c_sched), opt_i64_sql(canceled_at),
                opt_str_sql(clean_reason.as_deref()), opt_i64_sql(pre_debit_opt), now_ms.into(),
                sub_id.into(), (&ctx.shop_id).into(), input.expected_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
    ];
    let ev = DomainEvent::SubscriptionCanceled {
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub_id.clone(),
        immediate,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
    SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })
}

pub async fn get_subscription_heatmap(
    store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId, now_ms: i64,
) -> Result<Vec<BillingHeatmapCellDto>, EngineError> {
    guard_sub_read(ctx, "store_subscription", "subscription", "read")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "get_subscription_heatmap")?;
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;
    let invoices = SubscriptionCycleRepository::list_invoices(store, &ctx.shop_id, sub_id).await?;
    build_12_month_heatmap(&sub, &plan, &invoices, now_ms)
}

pub async fn list_subscription_cycles(
    store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
) -> Result<Vec<SubscriptionCycleDto>, EngineError> {
    let sub = retrieve_subscription(store, ctx, sub_id).await?;
    SubscriptionCycleRepository::list_cycles(store, &sub.shop_id, &sub.id).await
}

pub async fn list_subscription_invoices(
    store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
) -> Result<Vec<SubscriptionInvoiceDto>, EngineError> {
    let sub = retrieve_subscription(store, ctx, sub_id).await?;
    SubscriptionCycleRepository::list_invoices(store, &sub.shop_id, &sub.id).await
}

pub async fn list_subscription_events(
    store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
) -> Result<Vec<SubscriptionEventDto>, EngineError> {
    let sub = retrieve_subscription(store, ctx, sub_id).await?;
    SubscriptionCycleRepository::list_events(store, &sub.shop_id, &sub.id).await
}
