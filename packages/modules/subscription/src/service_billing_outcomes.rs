//! Lock-Guarded Renewal Outcome Recorder (Payment Success, Dunning Exponential Backoff,
//! Mandate Usage Tracking) & Order/GST Invoice OCC Attachment (`service_billing_outcomes.rs`).

use crate::inputs::{AttachOrderAndGstInput, RecordRenewalOutcomeInput};
use crate::models::{CycleKind, CycleStatus, MandateStatus, MandateUsageMode, SubscriptionStatus};
use crate::models_ops::SubscriptionCycleDto;
use crate::repository::{opt_i64_sql, opt_str_sql, SubscriptionRepository};
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service::{build_event_dto, guard_sub_write, insert_occ_guarded_event_stmt};
use crate::validators::{validate_cycle_transition, validate_subscription_transition};
use serde_json::{json, Map};
use std::rc::Rc;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{EngineError, LinearizableKey, RequestContext, SubscriptionId};
use storeos_locking::LockCoordinator;
use storeos_mod_common::billing_math::DAY_MS;
use storeos_mod_common::{
    commit_with_outbox, compute_dunning_backoff_ms, compute_rbi_pre_debit_at_ms,
    is_storefront_actor, OutboxMutation,
};

pub async fn record_renewal_outcome(
    store: &dyn SqlStore,
    locks: Rc<dyn LinearizableLock>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    sub_id: &SubscriptionId,
    input: RecordRenewalOutcomeInput,
    now_ms: i64,
) -> Result<(crate::models::CustomerSubscriptionDto, SubscriptionCycleDto), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: "subscription".into(),
            operation: "storefront_renewal_outcome_denied".into(),
        });
    }
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let coord = LockCoordinator::new(locks);
    let cyc_id_ref = input.cycle_id.clone();
    coord
        .execute_with_keys(
            &[LinearizableKey::SubscriptionCycleCharge {
                shop_id: ctx.shop_id.clone(),
                cycle_id: cyc_id_ref,
            }],
            30,
            |_| record_renewal_outcome_unlocked(store, sink, ctx, sub_id, input, now_ms),
        )
        .await
}

pub(crate) async fn record_renewal_outcome_unlocked(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    sub_id: &SubscriptionId,
    input: RecordRenewalOutcomeInput,
    now_ms: i64,
) -> Result<(crate::models::CustomerSubscriptionDto, SubscriptionCycleDto), EngineError> {
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    let cycle = SubscriptionCycleRepository::find_cycle_by_id(store, &ctx.shop_id, &input.cycle_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_cycle".into(), id: input.cycle_id.to_string() })?;
    if cycle.subscription_id != sub.id {
        return Err(EngineError::Validation { code: "CYCLE_SUBSCRIPTION_MISMATCH", message: "Cycle belongs to different subscription".into() });
    }
    if sub.version != input.expected_subscription_version || cycle.version != input.expected_cycle_version {
        return Err(EngineError::Conflict { message: "Subscription or cycle version mismatch".into() });
    }
    if cycle.status == CycleStatus::Paid {
        return Err(EngineError::Conflict { message: "Subscription cycle already settled".into() });
    }
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;

    if input.charge_succeeded {
        validate_cycle_transition(cycle.status, CycleStatus::Paid)?;
        validate_subscription_transition(sub.status, SubscriptionStatus::Active)?;
        let paid_amt = input.amount_paid_minor.unwrap_or(cycle.total_due_minor);
        paid_amt.validate_d1_safe()?;

        let (p_start, p_end, next_bill, pre_debit, inc_cycles) = if cycle.cycle_kind == CycleKind::ProrationDelta {
            (
                sub.current_period_start_ms,
                sub.current_period_end_ms,
                sub.next_billing_at_ms,
                sub.pre_debit_notify_at_ms,
                0_i64,
            )
        } else {
            let pd = if plan.require_rbi_pre_debit_notice {
                Some(compute_rbi_pre_debit_at_ms(cycle.period_end_ms, plan.pre_debit_lead_hours)?)
            } else {
                None
            };
            (cycle.period_start_ms, cycle.period_end_ms, cycle.period_end_ms, pd, 1_i64)
        };
        let new_credit = sub
            .credit_balance_minor
            .0
            .saturating_sub(cycle.proration_credit_applied_minor.0);

        let audit = build_event_dto(
            ctx, sub_id, Some(&cycle.id), "subscription.cycle_paid",
            &format!("Cycle #{} settled ({} minor)", cycle.cycle_number, paid_amt.0),
            Map::new(), now_ms,
        );
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE customer_subscriptions SET status = 'ACTIVE', current_period_start_ms = ?, current_period_end_ms = ?, next_billing_at_ms = ?, pre_debit_notify_at_ms = ?, last_billed_at_ms = ?, completed_cycles = completed_cycles + ?, credit_balance_minor = ?, dunning_attempt = 0, past_due_since_ms = NULL, grace_ends_at_ms = NULL, next_retry_at_ms = NULL, last_error_code = NULL, last_error_message = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![
                    p_start.into(), p_end.into(), next_bill.into(), opt_i64_sql(pre_debit), now_ms.into(),
                    inc_cycles.into(), new_credit.into(), now_ms.into(), sub_id.into(), (&ctx.shop_id).into(),
                    input.expected_subscription_version.into(),
                ],
            ),
            insert_occ_guarded_event_stmt(&audit)?,
            SqlStmt::new(
                "UPDATE subscription_cycles SET status = 'PAID', amount_paid_minor = ?, payment_id = COALESCE(?, payment_id), provider_payment_ref = COALESCE(?, provider_payment_ref), external_invoice_id = COALESCE(?, external_invoice_id), order_id = COALESCE(?, order_id), gst_invoice_id = COALESCE(?, gst_invoice_id), attempt_count = attempt_count + 1, paid_at_ms = ?, next_retry_at_ms = NULL, last_error_code = NULL, last_error_message = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![
                    paid_amt.0.into(),
                    input.payment_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    opt_str_sql(input.provider_payment_ref.as_deref()),
                    opt_str_sql(input.external_invoice_id.as_deref()),
                    input.order_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.gst_invoice_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(), now_ms.into(), (&cycle.id).into(), (&ctx.shop_id).into(),
                    input.expected_cycle_version.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE subscription_invoices SET status = 'PAID', outstanding_minor = 0, paid_at_ms = ?, order_id = COALESCE(?, order_id), gst_invoice_id = COALESCE(?, gst_invoice_id), version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND cycle_id = ?",
                vec![
                    now_ms.into(),
                    input.order_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.gst_invoice_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(), (&ctx.shop_id).into(), (&cycle.id).into(),
                ],
            ),
        ];

        if let Some(ref mid) = sub.mandate_id
            && let Some(m) = SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mid).await?
        {
            let next_m_status = if m.usage_mode == MandateUsageMode::SingleUse {
                MandateStatus::Exhausted.as_str()
            } else {
                m.status.as_str()
            };
            stmts.push(SqlStmt::new(
                "UPDATE subscription_mandates SET total_debited_minor = total_debited_minor + ?, debit_count = debit_count + 1, last_debited_at_ms = ?, status = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![paid_amt.0.into(), now_ms.into(), next_m_status.into(), now_ms.into(), mid.into(), (&ctx.shop_id).into(), m.version.into()],
            ));
        }

        let ev = DomainEvent::SubscriptionCyclePaid {
            shop_id: ctx.shop_id.clone(),
            subscription_id: sub.id.clone(),
            cycle_id: cycle.id.clone(),
            amount_minor: paid_amt,
            currency: cycle.currency_code,
        };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
    } else {
        let next_attempt = sub.dunning_attempt.saturating_add(1);
        let past_due_since = sub.past_due_since_ms.unwrap_or(now_ms);
        let grace_ends = sub
            .grace_ends_at_ms
            .unwrap_or_else(|| past_due_since + i64::from(plan.grace_period_days) * DAY_MS);
        let exhausted = next_attempt >= sub.max_dunning_attempts || now_ms >= grace_ends;

        let err_code = input.failure_code.as_deref().unwrap_or("CHARGE_FAILED").to_string();
        let err_msg = input.failure_reason.unwrap_or_else(|| "Recurring payment attempt failed".into());

        let (next_sub_st, next_cyc_st, next_retry) = if exhausted {
            let terminal_st = if plan.cancel_after_grace { SubscriptionStatus::Expired } else { SubscriptionStatus::Unpaid };
            validate_subscription_transition(sub.status, terminal_st)?;
            validate_cycle_transition(cycle.status, CycleStatus::Failed)?;
            (terminal_st, CycleStatus::Failed, None)
        } else {
            validate_subscription_transition(sub.status, SubscriptionStatus::PastDue)?;
            validate_cycle_transition(cycle.status, CycleStatus::Retrying)?;
            let backoff = compute_dunning_backoff_ms(next_attempt);
            (SubscriptionStatus::PastDue, CycleStatus::Retrying, Some(now_ms + backoff))
        };

        let audit = build_event_dto(
            ctx, sub_id, Some(&cycle.id), "subscription.payment_failed",
            &format!("Charge failed (attempt {next_attempt}, code={err_code})"),
            Map::from_iter([("exhausted".into(), json!(exhausted))]), now_ms,
        );
        let stmts = vec![
            SqlStmt::new(
                "UPDATE customer_subscriptions SET status = ?, dunning_attempt = ?, past_due_since_ms = ?, grace_ends_at_ms = ?, next_retry_at_ms = ?, last_error_code = ?, last_error_message = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![
                    next_sub_st.as_str().into(), i64::from(next_attempt).into(), past_due_since.into(),
                    grace_ends.into(), opt_i64_sql(next_retry), err_code.as_str().into(),
                    err_msg.as_str().into(), now_ms.into(), sub_id.into(), (&ctx.shop_id).into(),
                    input.expected_subscription_version.into(),
                ],
            ),
            insert_occ_guarded_event_stmt(&audit)?,
            SqlStmt::new(
                "UPDATE subscription_cycles SET status = ?, attempt_count = attempt_count + 1, next_retry_at_ms = ?, last_error_code = ?, last_error_message = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![
                    next_cyc_st.as_str().into(), opt_i64_sql(next_retry), err_code.as_str().into(),
                    err_msg.as_str().into(), now_ms.into(), (&cycle.id).into(), (&ctx.shop_id).into(),
                    input.expected_cycle_version.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE subscription_invoices SET status = 'PAST_DUE', version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND cycle_id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&cycle.id).into()],
            ),
        ];

        let ev = if exhausted {
            DomainEvent::SubscriptionExpired {
                shop_id: ctx.shop_id.clone(),
                subscription_id: sub.id.clone(),
                reason: err_code,
            }
        } else {
            DomainEvent::SubscriptionPaymentFailed {
                shop_id: ctx.shop_id.clone(),
                subscription_id: sub.id.clone(),
                cycle_id: cycle.id.clone(),
                attempt: next_attempt,
                reason: err_code,
            }
        };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
    }

    let updated_sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    let updated_cyc = SubscriptionCycleRepository::find_cycle_by_id(store, &ctx.shop_id, &cycle.id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_cycle".into(), id: cycle.id.to_string() })?;
    Ok((updated_sub, updated_cyc))
}

pub async fn attach_order_and_gst_invoice(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    sub_id: &SubscriptionId,
    input: AttachOrderAndGstInput,
    now_ms: i64,
) -> Result<SubscriptionCycleDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "attach_order_denied".into() });
    }
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let cycle = SubscriptionCycleRepository::find_cycle_by_id(store, &ctx.shop_id, &input.cycle_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_cycle".into(), id: input.cycle_id.to_string() })?;
    if &cycle.subscription_id != sub_id {
        return Err(EngineError::Validation { code: "CYCLE_SUBSCRIPTION_MISMATCH", message: "Cycle belongs to another subscription".into() });
    }
    if cycle.version != input.expected_cycle_version {
        return Err(EngineError::Conflict { message: "Subscription cycle version mismatch".into() });
    }
    let audit = build_event_dto(
        ctx, sub_id, Some(&cycle.id), "subscription.order_attached",
        "Linked fulfillment order & GST invoice",
        Map::from_iter([("order_id".into(), json!(input.order_id))]), now_ms,
    );
    let stmts = vec![
        SqlStmt::new(
            "UPDATE subscription_cycles SET order_id = ?, gst_invoice_id = COALESCE(?, gst_invoice_id), version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                (&input.order_id).into(),
                input.gst_invoice_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(), (&cycle.id).into(), (&ctx.shop_id).into(), input.expected_cycle_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
        SqlStmt::new(
            "UPDATE subscription_invoices SET order_id = ?, gst_invoice_id = COALESCE(?, gst_invoice_id), version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND cycle_id = ?",
            vec![
                (&input.order_id).into(),
                input.gst_invoice_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(), (&ctx.shop_id).into(), (&cycle.id).into(),
            ],
        ),
    ];
    let mutation = OutboxMutation::named(
        "subscription_cycle.order_attached",
        json!({ "shop_id": ctx.shop_id, "subscription_id": sub_id, "cycle_id": cycle.id, "order_id": input.order_id }),
    );
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    SubscriptionCycleRepository::find_cycle_by_id(store, &ctx.shop_id, &cycle.id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_cycle".into(), id: cycle.id.to_string() })
}
