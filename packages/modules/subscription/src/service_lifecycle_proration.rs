//! Shared proration persistence & GST delta invoicing helper (`service_lifecycle_proration.rs`).

use crate::engine_tax_invoice::compute_synthetic_charge_bill;
use crate::models::{
    CustomerSubscriptionDto, CycleKind, CycleStatus, SubscriptionItemDto, SubscriptionPlanDto,
    SubscriptionStatus,
};
use crate::models_ops::{
    ChargeMode, ProrationBehavior, SubscriptionCycleDto, SubscriptionInvoiceDto,
    SubscriptionInvoiceStatus,
};
use crate::repository::SubscriptionRepository;
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service::{
    build_event_dto, compute_items_subtotal_and_discount, insert_occ_guarded_event_stmt,
    resolve_seller_tax_context,
};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, Paise, RequestContext, SubscriptionCycleId, SubscriptionInvoiceId,
};
use storeos_mod_common::billing_math::DAY_MS;
use storeos_mod_common::{commit_with_outbox, compute_proration_delta, OutboxMutation};

#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_item_and_plan_change(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    sub: &CustomerSubscriptionDto,
    target_plan: Option<&SubscriptionPlanDto>,
    new_items: Vec<SubscriptionItemDto>,
    expected_version: i64,
    proration_behavior: ProrationBehavior,
    invoice_prefix: &str,
    now_ms: i64,
) -> Result<(CustomerSubscriptionDto, Option<SubscriptionCycleDto>, Option<SubscriptionInvoiceDto>), EngineError> {
    let eff_plan = match target_plan {
        Some(p) => p.clone(),
        None => SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
            .await?
            .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?,
    };
    let (new_subtotal, new_disc) = compute_items_subtotal_and_discount(&new_items, eff_plan.subscribe_discount_bps)?;
    let old_net = sub.recurring_subtotal_minor.0.saturating_sub(sub.discount_minor.0).max(0);
    let new_net = new_subtotal.0.saturating_sub(new_disc.0).max(0);
    let mut new_credit_bal = sub.credit_balance_minor.0;
    let mut delta_signed: i64 = 0;
    let mut cycle_out: Option<SubscriptionCycleDto> = None;
    let mut inv_out: Option<SubscriptionInvoiceDto> = None;

    if proration_behavior == ProrationBehavior::ImmediateChargeOrCredit
        && sub.status == SubscriptionStatus::Active
        && now_ms >= sub.current_period_start_ms
        && now_ms < sub.current_period_end_ms
    {
        let pr = compute_proration_delta(
            Paise(old_net), Paise(new_net), sub.current_period_start_ms, now_ms, sub.current_period_end_ms,
        )?;
        delta_signed = pr.net_delta_minor;
        if pr.credit_carry_forward_minor.0 > 0 {
            new_credit_bal = new_credit_bal
                .checked_add(pr.credit_carry_forward_minor.0)
                .ok_or(EngineError::MathOverflow)?;
            let _ = Paise(new_credit_bal).validate_d1_safe()?;
        } else if pr.net_delta_minor > 0 {
            let tax_ctx = resolve_seller_tax_context(
                store, &ctx.shop_id, Some(&sub.seller_state_code), Some(&sub.buyer_state_code), sub.buyer_gstin.as_deref(),
            )
            .await?;
            let bill = compute_synthetic_charge_bill(
                &ctx.shop_id, &sub.id, eff_plan.primary_product_id.clone(), "Mid-Cycle Proration Charge",
                &eff_plan.hsn_sac_code, eff_plan.is_service, eff_plan.gst_rate_bps,
                Paise(pr.net_delta_minor), eff_plan.tax_inclusive, &sub.seller_state_code,
                &sub.buyer_state_code, tax_ctx.force_zero_gst, Paise(new_credit_bal),
            )?;
            new_credit_bal = new_credit_bal.saturating_sub(bill.proration_credit_applied_minor.0);
            let cyc_num = SubscriptionCycleRepository::next_cycle_number(store, &ctx.shop_id, &sub.id).await?;
            let cyc_id = SubscriptionCycleId::new();
            let settled = bill.total_due_minor.0 == 0;
            let inv_num = SubscriptionCycleRepository::allocate_next_invoice_number(
                store, &ctx.shop_id, invoice_prefix, now_ms, sub.timezone_offset_secs, now_ms,
            )
            .await?;
            cycle_out = Some(SubscriptionCycleDto {
                id: cyc_id.clone(),
                shop_id: ctx.shop_id.clone(),
                subscription_id: sub.id.clone(),
                cycle_number: cyc_num,
                cycle_kind: CycleKind::ProrationDelta,
                idempotency_key: format!("sub_pror:{}:{cyc_num}:{now_ms}", sub.id),
                status: if settled { CycleStatus::Paid } else { CycleStatus::AwaitingCustomerAction },
                period_start_ms: now_ms,
                period_end_ms: sub.current_period_end_ms,
                due_at_ms: now_ms,
                pre_debit_notified_at_ms: None,
                pre_debit_notification_id: None,
                charge_mode: if settled { ChargeMode::CreditSettled } else { ChargeMode::CitCheckout },
                fallback_cit_reason: if settled { None } else { Some("Mid-cycle upgrade proration delta".into()) },
                currency_code: sub.currency_code,
                subtotal_minor: bill.subtotal_minor,
                discount_minor: Paise::ZERO,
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
                paid_at_ms: if settled { Some(now_ms) } else { None },
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            });
            inv_out = Some(SubscriptionInvoiceDto {
                id: SubscriptionInvoiceId::new(),
                shop_id: ctx.shop_id.clone(),
                subscription_id: sub.id.clone(),
                cycle_id: cyc_id,
                invoice_number: inv_num,
                status: if settled { SubscriptionInvoiceStatus::Paid } else { SubscriptionInvoiceStatus::Issued },
                issued_at_ms: now_ms,
                due_at_ms: now_ms + i64::from(eff_plan.days_until_due) * DAY_MS,
                paid_at_ms: if settled { Some(now_ms) } else { None },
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
            });
        }
    }

    let audit = build_event_dto(
        ctx, &sub.id, cycle_out.as_ref().map(|c| &c.id), "subscription.plan_or_items_updated",
        &format!("Updated to plan {} (proration_delta={delta_signed})", eff_plan.slug),
        Map::from_iter([("delta_minor".into(), json!(delta_signed))]), now_ms,
    );
    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE customer_subscriptions SET plan_id = ?, recurring_subtotal_minor = ?, discount_bps = ?, discount_minor = ?, credit_balance_minor = ?, tax_inclusive = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                (&eff_plan.id).into(), new_subtotal.0.into(), i64::from(eff_plan.subscribe_discount_bps).into(),
                new_disc.0.into(), new_credit_bal.into(), eff_plan.tax_inclusive.into(), now_ms.into(),
                (&sub.id).into(), (&ctx.shop_id).into(), expected_version.into(),
            ],
        ),
        insert_occ_guarded_event_stmt(&audit)?,
        SqlStmt::new(
            "UPDATE customer_subscription_items SET is_active = 0, updated_at_ms = ? WHERE shop_id = ? AND subscription_id = ? AND is_active = 1",
            vec![now_ms.into(), (&ctx.shop_id).into(), (&sub.id).into()],
        ),
    ];
    for it in &new_items {
        stmts.push(SubscriptionRepository::insert_sub_item_stmt(it, now_ms));
    }
    if let Some(ref c) = cycle_out {
        stmts.push(SubscriptionCycleRepository::insert_cycle_stmt(c));
    }
    if let Some(ref inv) = inv_out {
        stmts.push(SubscriptionCycleRepository::insert_invoice_stmt(inv)?);
    }

    let ev = DomainEvent::SubscriptionPlanSwitched {
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub.id.clone(),
        from_plan_id: sub.plan_id.clone(),
        to_plan_id: eff_plan.id,
        proration_delta_minor: delta_signed,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;

    let updated = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, &sub.id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub.id.to_string() })?;
    Ok((updated, cycle_out, inv_out))
}
