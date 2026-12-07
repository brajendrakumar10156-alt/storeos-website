//! Subscription initial INSERT statement builder & CIT 15-min checkout confirmation (`service_lifecycle_confirm.rs`).

use crate::engine_schedule::resolve_next_billing_window;
use crate::inputs::ConfirmInitialCheckoutInput;
use crate::models::{
    CustomerSubscriptionDto, CycleStatus, MandateStatus, SubscriptionCryptoKeys, SubscriptionStatus,
};
use crate::models_ops::SubscriptionCycleDto;
use crate::repository::{opt_i64_sql, opt_str_sql, SubscriptionRepository};
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service::{
    assert_sub_customer_scope, build_event_dto, compute_portal_secret_hmac, guard_sub_write,
    insert_occ_guarded_event_stmt,
};
use crate::validators::{validate_cycle_transition, validate_subscription_transition};
use chrono::{Datelike, FixedOffset, TimeZone};
use serde_json::Map;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::security::hmac::constant_time_eq;
use storeos_kernel::types::{EngineError, RequestContext, SubscriptionId};
use storeos_mod_common::{
    commit_with_outbox, is_storefront_actor, resolve_initial_billing_cycle, OutboxMutation,
};

pub(crate) fn insert_subscription_stmt(
    sub: &CustomerSubscriptionDto,
    meta_json: &str,
    portal_hmac: Option<&str>,
    portal_exp: Option<i64>,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO customer_subscriptions (
            id, shop_id, customer_id, plan_id, mandate_id, merchant_reference_id, status,
            timezone, timezone_offset_secs, anchor_day, anchor_month, started_at_ms,
            trial_starts_at_ms, trial_ends_at_ms, current_period_start_ms, current_period_end_ms,
            next_billing_at_ms, pre_debit_notify_at_ms, last_billed_at_ms, pause_scheduled_at_ms,
            paused_at_ms, pause_expires_at_ms, cancel_at_period_end, cancel_scheduled_at_ms,
            canceled_at_ms, cancel_reason, completed_cycles, skipped_cycles, currency_code,
            recurring_subtotal_minor, discount_bps, discount_minor, credit_balance_minor,
            tax_inclusive, seller_state_code, buyer_state_code, buyer_gstin, dunning_attempt,
            max_dunning_attempts, past_due_since_ms, grace_ends_at_ms, next_retry_at_ms,
            last_error_code, last_error_message, portal_client_secret_hmac,
            portal_secret_expires_at_ms, metadata_json, version, created_at_ms, updated_at_ms,
            deleted_at_ms
        ) VALUES (
            ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL,
            0, NULL, NULL, NULL, ?, 0, ?, ?, ?, ?, 0, ?, ?, ?, ?, 0, ?, NULL, NULL, NULL,
            NULL, NULL, ?, ?, ?, 1, ?, ?, NULL
        )",
        vec![
            (&sub.id).into(), (&sub.shop_id).into(), (&sub.customer_id).into(), (&sub.plan_id).into(),
            sub.mandate_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            opt_str_sql(sub.merchant_reference_id.as_deref()), sub.status.as_str().into(),
            sub.timezone.as_str().into(), i64::from(sub.timezone_offset_secs).into(),
            i64::from(sub.anchor_day).into(), i64::from(sub.anchor_month).into(), sub.started_at_ms.into(),
            opt_i64_sql(sub.trial_starts_at_ms), opt_i64_sql(sub.trial_ends_at_ms),
            sub.current_period_start_ms.into(), sub.current_period_end_ms.into(),
            sub.next_billing_at_ms.into(), opt_i64_sql(sub.pre_debit_notify_at_ms),
            opt_i64_sql(sub.last_billed_at_ms), i64::from(sub.completed_cycles).into(),
            sub.currency_code.as_str().into(), sub.recurring_subtotal_minor.0.into(),
            i64::from(sub.discount_bps).into(), sub.discount_minor.0.into(), sub.tax_inclusive.into(),
            sub.seller_state_code.as_str().into(), sub.buyer_state_code.as_str().into(),
            opt_str_sql(sub.buyer_gstin.as_deref()), i64::from(sub.max_dunning_attempts).into(),
            opt_str_sql(portal_hmac), opt_i64_sql(portal_exp), meta_json.into(),
            sub.created_at_ms.into(), sub.updated_at_ms.into(),
        ],
    )
}

pub async fn confirm_initial_checkout(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    keys: &SubscriptionCryptoKeys, sub_id: &SubscriptionId,
    input: ConfirmInitialCheckoutInput, now_ms: i64,
) -> Result<(CustomerSubscriptionDto, SubscriptionCycleDto), EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let (sub, secret_hmac_opt, secret_exp_opt) =
        SubscriptionRepository::find_subscription_raw_by_id(store, &ctx.shop_id, sub_id)
            .await?
            .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "confirm_initial_checkout")?;
    if sub.version != input.expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    if is_storefront_actor(&ctx.actor) {
        let Some(ref stored_hmac) = secret_hmac_opt else {
            return Err(EngineError::Unauthorized("No active checkout challenge remains".into()));
        };
        let Some(exp_ms) = secret_exp_opt else {
            return Err(EngineError::Unauthorized("Checkout challenge expired".into()));
        };
        if now_ms > exp_ms {
            return Err(EngineError::Unauthorized("Portal checkout secret expired".into()));
        }
        let Some(ref provided) = input.portal_client_secret else {
            return Err(EngineError::Unauthorized("portal_client_secret required".into()));
        };
        let actual_hmac = compute_portal_secret_hmac(keys, &ctx.shop_id, sub_id, provided)?;
        if !constant_time_eq(actual_hmac.as_bytes(), stored_hmac.as_bytes()) {
            return Err(EngineError::Unauthorized("Invalid portal_client_secret".into()));
        }
    }
    if input.payment_id.is_none() && input.provider_payment_ref.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(EngineError::Validation {
            code: "PAYMENT_PROOF_REQUIRED",
            message: "payment_id or provider_payment_ref required".into(),
        });
    }

    let cycle = SubscriptionCycleRepository::find_latest_cycle_for_sub(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_cycle".into(), id: sub_id.to_string() })?;
    validate_cycle_transition(cycle.status, CycleStatus::Paid)?;

    if let Some(ref mid) = input.mandate_id {
        let m = SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mid)
            .await?
            .ok_or_else(|| EngineError::NotFound { entity: "subscription_mandate".into(), id: mid.to_string() })?;
        if m.customer_id != sub.customer_id || m.currency_code != sub.currency_code || m.status != MandateStatus::Active {
            return Err(EngineError::Validation { code: "INVALID_MANDATE", message: "Inactive or mismatched mandate".into() });
        }
    }

    let next_sub_status = if sub.status == SubscriptionStatus::Incomplete {
        validate_subscription_transition(sub.status, SubscriptionStatus::Active)?;
        SubscriptionStatus::Active
    } else {
        sub.status
    };
    let next_completed = if sub.status == SubscriptionStatus::Incomplete {
        sub.completed_cycles.saturating_add(1)
    } else {
        sub.completed_cycles
    };
    let merged_mandate = input.mandate_id.or_else(|| sub.mandate_id.clone());

    let audit = build_event_dto(
        ctx, sub_id, Some(&cycle.id), "subscription.initial_confirmed",
        "Initial checkout confirmed & paid", Map::new(), now_ms,
    );
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET status = ?, mandate_id = COALESCE(?, mandate_id), completed_cycles = ?, last_billed_at_ms = ?, portal_client_secret_hmac = NULL, portal_secret_expires_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                next_sub_status.as_str().into(),
                merged_mandate.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                i64::from(next_completed).into(), now_ms.into(), now_ms.into(),
                sub_id.into(), (&ctx.shop_id).into(), input.expected_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
        SqlStmt::new(
            "UPDATE subscription_cycles SET status = 'PAID', amount_paid_minor = total_due_minor, payment_id = COALESCE(?, payment_id), provider_payment_ref = COALESCE(?, provider_payment_ref), paid_at_ms = ?, attempt_count = attempt_count + 1, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                input.payment_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                opt_str_sql(input.provider_payment_ref.as_deref()),
                now_ms.into(), now_ms.into(), (&cycle.id).into(), (&ctx.shop_id).into(), cycle.version.into(),
            ],
        ),
        SqlStmt::new(
            "UPDATE subscription_invoices SET status = 'PAID', outstanding_minor = 0, paid_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND cycle_id = ?",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&cycle.id).into()],
        ),
    ];

    let ev = DomainEvent::SubscriptionActivated {
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub_id.clone(),
        customer_id: sub.customer_id,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;

    let updated_sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    let updated_cyc = SubscriptionCycleRepository::find_cycle_by_id(store, &ctx.shop_id, &cycle.id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_cycle".into(), id: cycle.id.to_string() })?;
    Ok((updated_sub, updated_cyc))
}

pub async fn restart_subscription(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub_id: &SubscriptionId, expected_version: i64, now_ms: i64,
) -> Result<CustomerSubscriptionDto, EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "restart_subscription")?;
    if sub.version != expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    if !sub.status.is_terminal() {
        return Err(EngineError::InvalidStateTransition {
            entity: "customer_subscription", from: sub.status.as_str().into(), to: "RESTART".into(),
        });
    }
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;
    if !plan.is_active {
        return Err(EngineError::Validation { code: "PLAN_INACTIVE", message: "Plan inactive".into() });
    }
    let (ad, p_start, p_end) = resolve_initial_billing_cycle(
        plan.anchor_day_policy, plan.custom_anchor_day, now_ms, sub.timezone_offset_secs,
        plan.billing_interval, plan.interval_count, plan.follow_calendar_months,
    )?;
    let anchor_month: u8 = FixedOffset::east_opt(sub.timezone_offset_secs)
        .and_then(|tz| tz.timestamp_millis_opt(p_start).single())
        .and_then(|dt| u8::try_from(dt.month()).ok())
        .unwrap_or(1);
    let (_, _, pre_debit) = resolve_next_billing_window(
        ad, p_end, sub.timezone_offset_secs, plan.billing_interval, plan.interval_count,
        plan.follow_calendar_months, plan.require_rbi_pre_debit_notice, plan.pre_debit_lead_hours,
    )?;
    let audit = build_event_dto(ctx, sub_id, None, "subscription.restarted", "Subscription restarted cleanly", Map::new(), now_ms);
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET status = 'ACTIVE', anchor_day = ?, anchor_month = ?, current_period_start_ms = ?, current_period_end_ms = ?, next_billing_at_ms = ?, pre_debit_notify_at_ms = ?, paused_at_ms = NULL, pause_scheduled_at_ms = NULL, pause_expires_at_ms = NULL, cancel_at_period_end = 0, cancel_scheduled_at_ms = NULL, canceled_at_ms = NULL, cancel_reason = NULL, dunning_attempt = 0, past_due_since_ms = NULL, grace_ends_at_ms = NULL, next_retry_at_ms = NULL, last_error_code = NULL, last_error_message = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                i64::from(ad).into(), i64::from(anchor_month).into(), p_start.into(), p_end.into(), p_end.into(),
                opt_i64_sql(pre_debit), now_ms.into(), sub_id.into(), (&ctx.shop_id).into(), expected_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
    ];
    let ev = DomainEvent::SubscriptionActivated {
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub_id.clone(),
        customer_id: sub.customer_id,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
    SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })
}
