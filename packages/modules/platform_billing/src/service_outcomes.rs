//! Renewal Outcome Recorder (Payment Success / Dunning Backoff / `no_dunning_followup` Halting) (`service_outcomes.rs`).

use crate::inputs::RecordRenewalOutcomeInput;
use crate::models::{
    PlatformCycleStatus, PlatformMandateStatus, PlatformSubscriptionState,
    TenantPlatformSubscriptionDto,
};
use crate::models_ops::PlatformCycleDto;
use crate::repository::PlatformBillingRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_mandates::PlatformMandateRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{commit_pb_statements, guard_operator_write, make_audit_event};
use crate::service_lifecycle_init::{compute_pre_debit_at_ms, sync_store_subscription_state};
use crate::validators::{validate_cycle_transition, validate_subscription_transition};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{Actor, EngineError, Paise, RequestContext, ShopId};
use storeos_mod_common::billing_math::DAY_MS;
use storeos_mod_common::compute_dunning_backoff_ms;

pub async fn record_renewal_outcome(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    shop_id: &ShopId,
    input: RecordRenewalOutcomeInput,
    now_ms: i64,
) -> Result<(TenantPlatformSubscriptionDto, PlatformCycleDto), EngineError> {
    if matches!(ctx.actor, Actor::WebhookVerifier { .. }) {
        // Already authenticated & signature-verified by `handle_webhook`
    } else {
        guard_operator_write(ctx, "platform_cycle", "update")?;
    }
    record_renewal_outcome_unlocked(store, store_db, sink, ctx, shop_id, input, now_ms).await
}

pub(crate) async fn record_renewal_outcome_unlocked(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    shop_id: &ShopId,
    input: RecordRenewalOutcomeInput,
    now_ms: i64,
) -> Result<(TenantPlatformSubscriptionDto, PlatformCycleDto), EngineError> {
    let mut sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })?;
    let mut cyc = PlatformCycleRepository::find_cycle_by_id(store, shop_id, &input.cycle_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_cycle".to_string(),
            id: input.cycle_id.to_string(),
        })?;
    if cyc.subscription_id != sub.id {
        return Err(EngineError::Validation {
            code: "CYCLE_SUBSCRIPTION_MISMATCH",
            message: "Cycle does not belong to shop subscription".to_string(),
        });
    }
    if sub.version != input.expected_subscription_version || cyc.version != input.expected_cycle_version {
        return Err(EngineError::Conflict {
            message: "Subscription or cycle version mismatch".to_string(),
        });
    }
    if cyc.status == PlatformCycleStatus::Paid {
        return Ok((sub, cyc));
    }

    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;
    let plan = &sub.plan_snapshot;

    if input.charge_succeeded {
        validate_cycle_transition(cyc.status, PlatformCycleStatus::Paid)?;
        validate_subscription_transition(sub.state, PlatformSubscriptionState::Active)?;
        let paid_amt = input.amount_paid_minor.unwrap_or(cyc.total_due_minor);
        paid_amt.validate_d1_safe()?;

        cyc.status = PlatformCycleStatus::Paid;
        cyc.amount_paid_minor = paid_amt;
        cyc.provider_payment_ref = input.provider_payment_ref.or(cyc.provider_payment_ref);
        cyc.attempt_count = cyc.attempt_count.saturating_add(1);
        cyc.next_retry_at_ms = None;
        cyc.last_error_code = None;
        cyc.paid_at_ms = Some(now_ms);
        cyc.updated_at_ms = now_ms;

        sub.state = PlatformSubscriptionState::Active;
        sub.current_period_start_ms = cyc.period_start_ms;
        sub.current_period_end_ms = cyc.period_end_ms;
        sub.next_billing_at_ms = cyc.period_end_ms;
        sub.pre_debit_notify_at_ms = compute_pre_debit_at_ms(&ctrl, plan, cyc.period_end_ms);
        sub.credit_balance_minor = Paise(
            sub.credit_balance_minor
                .0
                .saturating_sub(cyc.proration_credit_applied_minor.0),
        );
        sub.remaining_intro_cycles = sub.remaining_intro_cycles.saturating_sub(1);
        sub.remaining_coupon_cycles = sub.remaining_coupon_cycles.saturating_sub(1);
        sub.dunning_attempt = 0;
        sub.grace_ends_at_ms = None;
        sub.halted_at_ms = None;
        sub.halt_reason = None;
        sub.next_retry_at_ms = None;
        sub.last_error_code = None;
        sub.last_error_message = None;
        sub.updated_at_ms = now_ms;

        let mut stmts = vec![
            PlatformCycleRepository::update_cycle_stmt(&cyc, input.expected_cycle_version),
            PlatformSubscriptionRepository::update_subscription_stmt(
                &sub,
                input.expected_subscription_version,
            )?,
        ];
        if let Some(mut inv) =
            PlatformCycleRepository::find_invoice_by_cycle(store, shop_id, &cyc.id).await?
        {
            let iv = inv.version;
            inv.outstanding_minor = Paise::ZERO;
            inv.status = "PAID".to_string();
            inv.paid_at_ms = Some(now_ms);
            inv.updated_at_ms = now_ms;
            stmts.push(PlatformCycleRepository::update_invoice_settlement_stmt(&inv, iv));
        }
        if let Some(ref mid) = sub.mandate_id
            && let Some(mut m) = PlatformMandateRepository::find_mandate_by_id(store, shop_id, mid).await?
            && m.status == PlatformMandateStatus::Active
        {
            let mv = m.version;
            m.total_debited_minor = Paise(
                m.total_debited_minor
                    .0
                    .checked_add(paid_amt.0)
                    .ok_or(EngineError::MathOverflow)?,
            );
            m.debit_count = m.debit_count.saturating_add(1);
            m.updated_at_ms = now_ms;
            stmts.push(PlatformMandateRepository::update_mandate_stmt(&m, mv));
        }

        let audit = make_audit_event(
            ctx,
            shop_id,
            "platform_cycle.paid",
            format!("Settled cycle #{} ({} minor)", cyc.cycle_number, paid_amt.0),
            json!({ "cycle_id": cyc.id, "amount_paid_minor": paid_amt.0 }),
            now_ms,
        );
        commit_pb_statements(
            store,
            sink,
            ctx,
            stmts,
            Some(audit),
            PlatformBillingEvent::CyclePaid {
                subscription_id: sub.id.clone(),
                cycle_id: cyc.id.clone(),
                amount_minor: paid_amt,
                currency: cyc.currency_code,
            },
            now_ms,
        )
        .await?;
        sync_store_subscription_state(store_db, sink, ctx, shop_id, PlatformSubscriptionState::Active, now_ms).await?;
    } else {
        let overrides = PlatformSubscriptionRepository::find_overrides_by_shop(store, shop_id).await?;
        let no_dunning = overrides.is_some_and(|o| o.no_dunning_followup);
        let next_attempt = sub.dunning_attempt.saturating_add(1);
        let grace_days = plan.grace_period_days.unwrap_or(ctrl.default_grace_period_days);
        let grace_end = sub
            .grace_ends_at_ms
            .unwrap_or_else(|| now_ms + i64::from(grace_days) * DAY_MS);
        let exhausted = no_dunning || next_attempt >= sub.max_dunning_attempts || now_ms >= grace_end;
        let err_code = input.failure_code.unwrap_or_else(|| "CHARGE_FAILED".to_string());

        if exhausted {
            validate_cycle_transition(cyc.status, PlatformCycleStatus::Failed)?;
            validate_subscription_transition(sub.state, PlatformSubscriptionState::Halted)?;
            cyc.status = PlatformCycleStatus::Failed;
            cyc.next_retry_at_ms = None;
            sub.state = PlatformSubscriptionState::Halted;
            sub.halted_at_ms = Some(now_ms);
            sub.halt_reason = Some(err_code.clone());
            sub.next_retry_at_ms = None;
        } else {
            validate_cycle_transition(cyc.status, PlatformCycleStatus::Retrying)?;
            validate_subscription_transition(sub.state, PlatformSubscriptionState::PastDueGrace)?;
            let retry_at = now_ms + compute_dunning_backoff_ms(next_attempt);
            cyc.status = PlatformCycleStatus::Retrying;
            cyc.next_retry_at_ms = Some(retry_at);
            sub.state = PlatformSubscriptionState::PastDueGrace;
            sub.grace_ends_at_ms = Some(grace_end);
            sub.next_retry_at_ms = Some(retry_at);
        }

        cyc.attempt_count = cyc.attempt_count.saturating_add(1);
        cyc.last_error_code = Some(err_code.clone());
        cyc.updated_at_ms = now_ms;
        sub.dunning_attempt = next_attempt;
        sub.last_error_code = Some(err_code.clone());
        sub.updated_at_ms = now_ms;

        let stmts = vec![
            PlatformCycleRepository::update_cycle_stmt(&cyc, input.expected_cycle_version),
            PlatformSubscriptionRepository::update_subscription_stmt(
                &sub,
                input.expected_subscription_version,
            )?,
        ];
        let audit = make_audit_event(
            ctx,
            shop_id,
            "platform_cycle.payment_failed",
            format!("Cycle #{} payment failed (attempt {next_attempt}, halted={exhausted})", cyc.cycle_number),
            json!({ "cycle_id": cyc.id, "attempt": next_attempt, "halted": exhausted }),
            now_ms,
        );
        let ev = if exhausted {
            PlatformBillingEvent::TenantHalted {
                subscription_id: sub.id.clone(),
                reason: err_code,
            }
        } else {
            PlatformBillingEvent::PaymentFailed {
                subscription_id: sub.id.clone(),
                cycle_id: cyc.id.clone(),
                attempt: next_attempt,
                reason: err_code,
            }
        };
        commit_pb_statements(store, sink, ctx, stmts, Some(audit), ev, now_ms).await?;
        sync_store_subscription_state(store_db, sink, ctx, shop_id, sub.state, now_ms).await?;
    }

    let updated_sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".into(),
            id: shop_id.to_string(),
        })?;
    let updated_cyc = PlatformCycleRepository::find_cycle_by_id(store, shop_id, &cyc.id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_cycle".into(),
            id: cyc.id.to_string(),
        })?;
    Ok((updated_sub, updated_cyc))
}
