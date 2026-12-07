//! Billing Sweep Passes 4-5: RBI >= 24h Pre-Debit Notice Shield, Rs 15k AFA CIT Fallback,
//! Credit Carry-Forward Auto-Settle & Lock-Guarded MIT Dispatch (`service_billing_sweep_renewals.rs`).

use crate::decoders_cycles::decode_cycle_row;
use crate::engine_schedule::{count_due_cycles_capped, resolve_next_billing_window};
use crate::engine_tax_invoice::compute_subscription_bill;
use crate::models::{
    CustomerSubscriptionDto, CycleKind, CycleStatus, MandateStatus, SubscriptionMandateDto,
    SubscriptionPlanDto, SubscriptionStatus, MIN_RBI_PRE_DEBIT_LEAD_HOURS,
};
use crate::models_ops::{
    ChargeMode, SubscriptionCycleDto, SubscriptionInvoiceDto, SubscriptionInvoiceStatus,
    SweepReportDto,
};
use crate::repository::{opt_i64_sql, opt_str_sql, SubscriptionRepository};
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service::{
    build_event_dto, insert_occ_guarded_event_stmt, resolve_seller_tax_context,
};
use crate::service_billing_sweep::load_subs_by_query;
use serde_json::{json, Map};
use std::rc::Rc;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{
    EngineError, LinearizableKey, Paise, RequestContext, SubscriptionCycleId,
    SubscriptionInvoiceId,
};
use storeos_locking::LockCoordinator;
use storeos_mod_common::billing_math::{DAY_MS, HOUR_MS};
use storeos_mod_common::{commit_with_outbox, compute_rbi_pre_debit_at_ms, OutboxMutation};

fn evaluate_mit_eligibility(
    mandate_opt: Option<&SubscriptionMandateDto>,
    amount: Paise,
    plan_afa_limit: Paise,
    now_ms: i64,
) -> Result<(), &'static str> {
    if amount > plan_afa_limit {
        return Err("RBI_AFA_LIMIT_EXCEEDED");
    }
    let Some(m) = mandate_opt else {
        return Err("NO_ACTIVE_MANDATE");
    };
    if m.status != MandateStatus::Active {
        return Err("MANDATE_NOT_ACTIVE");
    }
    if !m.mandate_kind.supports_mit_debit() {
        return Err("INVOICE_ONLY_MANDATE");
    }
    if m.valid_until_ms.is_some_and(|v| now_ms >= v) {
        return Err("MANDATE_EXPIRED");
    }
    if amount > m.max_amount_minor {
        return Err("MANDATE_CAP_EXCEEDED");
    }
    Ok(())
}

async fn create_pre_debit_cycle_and_notify(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub: &CustomerSubscriptionDto, plan: &SubscriptionPlanDto,
    invoice_prefix: &str, now_ms: i64,
) -> Result<SubscriptionCycleDto, EngineError> {
    let cycle_idem = format!("sub_cyc:{}:{}", sub.id, sub.next_billing_at_ms);
    let tax_ctx = resolve_seller_tax_context(
        store, &ctx.shop_id, Some(&sub.seller_state_code), Some(&sub.buyer_state_code), sub.buyer_gstin.as_deref(),
    )
    .await?;
    let bill = compute_subscription_bill(
        &sub.items, sub.discount_bps, sub.tax_inclusive, &tax_ctx.seller_state_code,
        &tax_ctx.buyer_state_code, tax_ctx.force_zero_gst, 0, sub.credit_balance_minor,
    )?;
    let cyc_num = SubscriptionCycleRepository::next_cycle_number(store, &ctx.shop_id, &sub.id).await?;
    let (_, p_end, _) = resolve_next_billing_window(
        sub.anchor_day, sub.next_billing_at_ms, sub.timezone_offset_secs, plan.billing_interval,
        plan.interval_count, plan.follow_calendar_months, false, 0,
    )?;
    let inv_num = SubscriptionCycleRepository::allocate_next_invoice_number(
        store, &ctx.shop_id, invoice_prefix, now_ms, sub.timezone_offset_secs, now_ms,
    )
    .await?;
    let cyc_id = SubscriptionCycleId::new();
    let cycle = SubscriptionCycleDto {
        id: cyc_id.clone(),
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub.id.clone(),
        cycle_number: cyc_num,
        cycle_kind: CycleKind::Renewal,
        idempotency_key: cycle_idem.to_string(),
        status: CycleStatus::PreDebitNotified,
        period_start_ms: sub.next_billing_at_ms,
        period_end_ms: p_end,
        due_at_ms: sub.next_billing_at_ms,
        pre_debit_notified_at_ms: Some(now_ms),
        pre_debit_notification_id: Some(format!("rbi_pd_{cyc_id}")),
        charge_mode: ChargeMode::MitAutopay,
        fallback_cit_reason: None,
        currency_code: sub.currency_code,
        subtotal_minor: bill.subtotal_minor,
        discount_minor: bill.discount_minor,
        proration_credit_applied_minor: bill.proration_credit_applied_minor,
        late_fee_minor: Paise::ZERO,
        taxable_minor: bill.taxable_minor,
        cgst_minor: bill.cgst_minor,
        sgst_minor: bill.sgst_minor,
        igst_minor: bill.igst_minor,
        cess_minor: bill.cess_minor,
        round_off_minor: bill.round_off_minor,
        total_due_minor: bill.total_due_minor,
        amount_paid_minor: Paise::ZERO,
        credit_generated_minor: Paise::ZERO,
        payment_collection_id: None,
        payment_session_id: None,
        payment_id: None,
        provider_payment_ref: None,
        external_invoice_id: None,
        order_id: None,
        gst_invoice_id: None,
        attempt_count: 0,
        next_retry_at_ms: None,
        last_error_code: None,
        last_error_message: None,
        paid_at_ms: None,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let invoice = SubscriptionInvoiceDto {
        id: SubscriptionInvoiceId::new(),
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub.id.clone(),
        cycle_id: cyc_id.clone(),
        invoice_number: inv_num,
        status: SubscriptionInvoiceStatus::Issued,
        issued_at_ms: now_ms,
        due_at_ms: sub.next_billing_at_ms + i64::from(plan.days_until_due) * DAY_MS,
        paid_at_ms: None,
        currency_code: sub.currency_code,
        supply_type: bill.supply_type.to_string(),
        seller_state_code: tax_ctx.seller_state_code,
        buyer_state_code: tax_ctx.buyer_state_code,
        seller_gstin: tax_ctx.seller_gstin,
        buyer_gstin: tax_ctx.buyer_gstin,
        lines: bill.lines,
        hsn_summary: bill.hsn_summary,
        taxable_minor: bill.taxable_minor,
        cgst_minor: bill.cgst_minor,
        sgst_minor: bill.sgst_minor,
        igst_minor: bill.igst_minor,
        cess_minor: bill.cess_minor,
        round_off_minor: bill.round_off_minor,
        late_fee_minor: Paise::ZERO,
        total_minor: bill.invoice_total_minor,
        outstanding_minor: bill.total_due_minor,
        credit_note_total_minor: Paise::ZERO,
        order_id: None,
        gst_invoice_id: None,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let audit = build_event_dto(
        ctx, &sub.id, Some(&cyc_id), "subscription.pre_debit_notified",
        "Issued RBI >=24h pre-debit notice & GST invoice", Map::new(), now_ms,
    );
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET pre_debit_notify_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![now_ms.into(), (&sub.id).into(), (&ctx.shop_id).into(), sub.version.into()],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
        SubscriptionCycleRepository::insert_cycle_stmt(&cycle),
        SubscriptionCycleRepository::insert_invoice_stmt(&invoice)?,
    ];
    let ev = DomainEvent::SubscriptionPreDebitDue {
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub.id.clone(),
        cycle_id: cyc_id,
        customer_id: sub.customer_id.clone(),
        amount_minor: bill.total_due_minor,
        currency: sub.currency_code,
        debit_at_ms: sub.next_billing_at_ms,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
    Ok(cycle)
}

pub(crate) async fn send_rbi_pre_debit_notices(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    invoice_prefix: &str, now_ms: i64, report: &mut SweepReportDto,
) -> Result<(), EngineError> {
    let subs = load_subs_by_query(
        store,
        &ctx.shop_id,
        "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND status IN ('TRIALING', 'ACTIVE') AND cancel_at_period_end = 0 AND pause_scheduled_at_ms IS NULL AND cancel_scheduled_at_ms IS NULL AND pre_debit_notify_at_ms IS NOT NULL AND pre_debit_notify_at_ms <= ? AND next_billing_at_ms > ? AND deleted_at_ms IS NULL LIMIT 100",
        vec![(&ctx.shop_id).into(), now_ms.into(), now_ms.into()],
    )
    .await?;
    for sub in subs {
        let Some(plan) = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id).await? else {
            continue;
        };
        let idem = format!("sub_cyc:{}:{}", sub.id, sub.next_billing_at_ms);
        if SubscriptionCycleRepository::find_cycle_by_idempotency_key(store, &ctx.shop_id, &idem)
            .await?
            .is_some()
        {
            continue;
        }
        let _ = create_pre_debit_cycle_and_notify(store, sink, ctx, &sub, &plan, invoice_prefix, now_ms).await?;
        report.pre_debit_notified_count += 1;
    }
    Ok(())
}

pub(crate) async fn process_due_renewals(
    store: &dyn SqlStore, locks: Rc<dyn LinearizableLock>, sink: &dyn EventSink,
    ctx: &RequestContext, invoice_prefix: &str, now_ms: i64, report: &mut SweepReportDto,
) -> Result<(), EngineError> {
    let subs = load_subs_by_query(
        store,
        &ctx.shop_id,
        "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND status IN ('TRIALING', 'ACTIVE') AND next_billing_at_ms <= ? AND cancel_at_period_end = 0 AND pause_scheduled_at_ms IS NULL AND cancel_scheduled_at_ms IS NULL AND deleted_at_ms IS NULL LIMIT 100",
        vec![(&ctx.shop_id).into(), now_ms.into()],
    )
    .await?;

    for sub in subs {
        let Some(plan) = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id).await? else {
            continue;
        };
        let idem = format!("sub_cyc:{}:{}", sub.id, sub.next_billing_at_ms);
        let cycle_opt = SubscriptionCycleRepository::find_cycle_by_idempotency_key(store, &ctx.shop_id, &idem).await?;
        let (sub_cur, cyc) = match cycle_opt {
            Some(c) => (sub.clone(), c),
            None => {
                let created = create_pre_debit_cycle_and_notify(store, sink, ctx, &sub, &plan, invoice_prefix, now_ms).await?;
                if plan.require_rbi_pre_debit_notice && created.total_due_minor.0 > 0 {
                    report.pre_debit_notified_count += 1;
                    continue;
                }
                let refreshed = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, &sub.id)
                    .await?
                    .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub.id.to_string() })?;
                (refreshed, created)
            }
        };

        if !matches!(cyc.status, CycleStatus::Scheduled | CycleStatus::PreDebitNotified) {
            continue;
        }
        if plan.require_rbi_pre_debit_notice && cyc.total_due_minor.0 > 0 {
            let notified_at = cyc.pre_debit_notified_at_ms.unwrap_or(now_ms);
            if now_ms < notified_at + MIN_RBI_PRE_DEBIT_LEAD_HOURS * HOUR_MS {
                continue;
            }
        }

        let cyc_id = cyc.id.clone();
        let coord = LockCoordinator::new(locks.clone());
        let cyc_outcome = coord
            .execute_with_keys(
                &[LinearizableKey::SubscriptionCycleCharge { shop_id: ctx.shop_id.clone(), cycle_id: cyc_id.clone() }],
                30,
                |_| settle_or_dispatch_cycle(store, sink, ctx, &sub_cur, &plan, &cyc, now_ms),
            )
            .await?;

        match cyc_outcome {
            CycleDispatchOutcome::CreditSettled => report.credit_settled_cycles.push(cyc_id),
            CycleDispatchOutcome::MitReady => report.mit_ready_cycles.push(cyc_id),
            CycleDispatchOutcome::CitFallback => report.cit_fallback_cycles.push(cyc_id),
        }
    }
    Ok(())
}

pub(crate) async fn process_due_dunning_retries(
    store: &dyn SqlStore, locks: Rc<dyn LinearizableLock>, sink: &dyn EventSink,
    ctx: &RequestContext, now_ms: i64, report: &mut SweepReportDto,
) -> Result<(), EngineError> {
    let retry_rows = store
        .query_all(
            "SELECT * FROM subscription_cycles WHERE shop_id = ? AND status = 'RETRYING' AND next_retry_at_ms IS NOT NULL AND next_retry_at_ms <= ? LIMIT 100",
            vec![(&ctx.shop_id).into(), now_ms.into()],
        )
        .await?;
    for row in &retry_rows.rows {
        let cyc = decode_cycle_row(row)?;
        let Some(sub) = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, &cyc.subscription_id).await? else {
            continue;
        };
        if sub.status != SubscriptionStatus::PastDue {
            continue;
        }
        let Some(plan) = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id).await? else {
            continue;
        };
        let cyc_id = cyc.id.clone();
        let coord = LockCoordinator::new(locks.clone());
        let outcome = coord
            .execute_with_keys(
                &[LinearizableKey::SubscriptionCycleCharge { shop_id: ctx.shop_id.clone(), cycle_id: cyc_id.clone() }],
                30,
                |_| settle_or_dispatch_cycle(store, sink, ctx, &sub, &plan, &cyc, now_ms),
            )
            .await?;
        match outcome {
            CycleDispatchOutcome::CreditSettled => report.credit_settled_cycles.push(cyc_id),
            CycleDispatchOutcome::MitReady => report.mit_ready_cycles.push(cyc_id),
            CycleDispatchOutcome::CitFallback => report.cit_fallback_cycles.push(cyc_id),
        }
    }
    Ok(())
}

enum CycleDispatchOutcome {
    CreditSettled,
    MitReady,
    CitFallback,
}

async fn settle_or_dispatch_cycle(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub: &CustomerSubscriptionDto, plan: &SubscriptionPlanDto, cyc: &SubscriptionCycleDto,
    now_ms: i64,
) -> Result<CycleDispatchOutcome, EngineError> {
    if cyc.total_due_minor.0 == 0 {
        let _ = count_due_cycles_capped(cyc.due_at_ms, now_ms, plan.max_late_catchup_cycles);
        let p_start = cyc.period_start_ms;
        let p_end = cyc.period_end_ms;
        let pre_debit = if plan.require_rbi_pre_debit_notice {
            Some(compute_rbi_pre_debit_at_ms(p_end, plan.pre_debit_lead_hours)?)
        } else {
            None
        };
        let new_credit = sub.credit_balance_minor.0.saturating_sub(cyc.proration_credit_applied_minor.0);
        let audit = build_event_dto(ctx, &sub.id, Some(&cyc.id), "subscription.credit_settled", "Cycle settled by carry-forward credit", Map::new(), now_ms);
        let stmts = vec![
            SqlStmt::new(
                "UPDATE customer_subscriptions SET status = 'ACTIVE', current_period_start_ms = ?, current_period_end_ms = ?, next_billing_at_ms = ?, pre_debit_notify_at_ms = ?, last_billed_at_ms = ?, completed_cycles = completed_cycles + 1, credit_balance_minor = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![p_start.into(), p_end.into(), p_end.into(), opt_i64_sql(pre_debit), now_ms.into(), new_credit.into(), now_ms.into(), (&sub.id).into(), (&ctx.shop_id).into(), sub.version.into()],
            ),
            insert_occ_guarded_event_stmt(&audit)?,
            SqlStmt::new(
                "UPDATE subscription_cycles SET status = 'PAID', charge_mode = 'CREDIT_SETTLED', amount_paid_minor = 0, paid_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![now_ms.into(), now_ms.into(), (&cyc.id).into(), (&ctx.shop_id).into(), cyc.version.into()],
            ),
            SqlStmt::new(
                "UPDATE subscription_invoices SET status = 'PAID', outstanding_minor = 0, paid_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND cycle_id = ?",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&cyc.id).into()],
            ),
        ];
        let ev = DomainEvent::SubscriptionCyclePaid {
            shop_id: ctx.shop_id.clone(), subscription_id: sub.id.clone(),
            cycle_id: cyc.id.clone(), amount_minor: Paise::ZERO, currency: cyc.currency_code,
        };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
        return Ok(CycleDispatchOutcome::CreditSettled);
    }

    let mandate = match sub.mandate_id {
        Some(ref mid) => SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mid).await?,
        None => None,
    };
    match evaluate_mit_eligibility(mandate.as_ref(), cyc.total_due_minor, plan.auto_debit_afa_limit_minor, now_ms) {
        Ok(()) => {
            let stmts = vec![SqlStmt::new(
                "UPDATE subscription_cycles SET status = 'CHARGING_MIT', charge_mode = 'MIT_AUTOPAY', version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![now_ms.into(), (&cyc.id).into(), (&ctx.shop_id).into(), cyc.version.into()],
            )];
            let mutation = OutboxMutation::named("subscription_cycle.charging_mit", json!({ "shop_id": ctx.shop_id, "cycle_id": cyc.id }));
            commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
            Ok(CycleDispatchOutcome::MitReady)
        }
        Err(reason) => {
            let audit = build_event_dto(ctx, &sub.id, Some(&cyc.id), "subscription.cit_fallback", &format!("CIT checkout required: {reason}"), Map::new(), now_ms);
            let stmts = vec![
                SqlStmt::new(
                    "UPDATE subscription_cycles SET status = 'AWAITING_CUSTOMER_ACTION', charge_mode = 'CIT_CHECKOUT', fallback_cit_reason = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                    vec![opt_str_sql(Some(reason)), now_ms.into(), (&cyc.id).into(), (&ctx.shop_id).into(), cyc.version.into()],
                ),
                insert_occ_guarded_event_stmt(&audit)?,
            ];
            let mutation = OutboxMutation::named("subscription_cycle.cit_fallback", json!({ "shop_id": ctx.shop_id, "cycle_id": cyc.id, "reason": reason }));
            commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
            Ok(CycleDispatchOutcome::CitFallback)
        }
    }
}
