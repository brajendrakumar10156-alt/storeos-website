//! Billing sweep renewal & RBI >=24h Pre-Debit Notice + Rs 15,000 AFA fallback helpers.

use crate::engine_tax_invoice::compute_gst_invoice_bill;
use crate::models::{
    PlatformChargeMode, PlatformCycleKind, PlatformCycleStatus, PlatformGlobalControlsDto,
    PlatformMandateDto, PlatformMandateKind, PlatformMandateStatus, PlatformSubscriptionState,
    TenantPlatformSubscriptionDto, MIN_RBI_PRE_DEBIT_LEAD_HOURS,
};
use crate::models_ops::{PlatformCycleDto, PlatformInvoiceDto, PlatformSweepSummary};
use crate::repository_coupons::PlatformCouponRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_mandates::PlatformMandateRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::repository_wallets::PlatformWalletRepository;
use crate::service_helpers::{
    active_lut_tuple, commit_pb_named_mutation, commit_pb_statements,
    compute_coupon_discount_minor, make_audit_event, resolve_plan_price_for_currency,
};
use crate::service_lifecycle_init::{compute_pre_debit_at_ms, sync_store_subscription_state};
use crate::validators::{validate_cycle_transition, validate_subscription_transition};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{
    EngineError, Paise, PlatformCycleId, PlatformInvoiceId, RequestContext,
};
use storeos_mod_common::billing_math::HOUR_MS;
use storeos_mod_common::{advance_billing_period, BillingInterval};

pub(crate) fn evaluate_mit_eligibility(
    mandate_opt: Option<&PlatformMandateDto>,
    amount: Paise,
    afa_limit: Paise,
    now_ms: i64,
) -> Result<(), &'static str> {
    if amount > afa_limit {
        return Err("RBI_AFA_LIMIT_EXCEEDED");
    }
    let Some(m) = mandate_opt else {
        return Err("NO_ACTIVE_MANDATE");
    };
    if m.status != PlatformMandateStatus::Active {
        return Err("MANDATE_NOT_ACTIVE");
    }
    if !matches!(
        m.mandate_kind,
        PlatformMandateKind::UpiAutopay | PlatformMandateKind::CardSi | PlatformMandateKind::Enach
    ) {
        return Err("NON_MIT_MANDATE_KIND");
    }
    if m.valid_until_ms.is_some_and(|v| now_ms >= v) {
        return Err("MANDATE_EXPIRED");
    }
    if amount > m.max_amount_minor {
        return Err("MANDATE_CAP_EXCEEDED");
    }
    Ok(())
}

pub(crate) async fn create_pre_debit_cycle_and_notify(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    ctrl: &PlatformGlobalControlsDto,
    sub: &mut TenantPlatformSubscriptionDto,
    now_ms: i64,
) -> Result<PlatformCycleDto, EngineError> {
    let plan = &sub.plan_snapshot;
    let cyc_num =
        PlatformCycleRepository::next_cycle_number(store, &sub.shop_id, &sub.id).await?;
    let idem = format!("pb_cyc:{}:{}", sub.id, sub.next_billing_at_ms);

    let (catalog_base, catalog_intro) = resolve_plan_price_for_currency(plan, sub.currency_code);
    let using_intro = sub.remaining_intro_cycles > 0 && catalog_intro.is_some();
    let base_minor = if using_intro {
        catalog_intro.unwrap_or(sub.contracted_price_minor)
    } else if sub.is_grandfathered {
        sub.contracted_price_minor
    } else {
        catalog_base
    };

    let mut discount_minor = Paise::ZERO;
    if sub.remaining_coupon_cycles > 0
        && let Some(ref cid) = sub.coupon_id
        && let Some(cp) = PlatformCouponRepository::find_coupon_by_id(store, cid).await?
        && let Ok(d) = compute_coupon_discount_minor(
            &cp,
            base_minor,
            sub.currency_code,
            &sub.plan_key,
            using_intro,
            now_ms,
        )
    {
        discount_minor = d;
    }

    let wallet_opt = PlatformWalletRepository::get_wallet_by_shop(store, &sub.shop_id).await?;
    let overage_minor = wallet_opt
        .as_ref()
        .map_or(Paise::ZERO, |w| w.current_period_overage_minor);
    let receivable_collected = sub.receivable_balance_minor;

    let gross = base_minor
        .0
        .saturating_add(overage_minor.0)
        .saturating_add(receivable_collected.0)
        .saturating_sub(discount_minor.0)
        .max(0);
    let credit_applied = sub.credit_balance_minor.0.min(gross);
    let net_taxable_arg = Paise(gross.saturating_sub(credit_applied));

    let bill = compute_gst_invoice_bill(
        sub.currency_code,
        &format!("{} Renewal", plan.display_name),
        &plan.sac_code,
        net_taxable_arg,
        plan.gst_rate_bps,
        sub.tax_inclusive,
        sub.gst_treatment,
        &ctrl.seller_state_code,
        &sub.buyer_country_code,
        &sub.buyer_state_code,
        active_lut_tuple(ctrl),
        ctrl.usd_inr_effective_rate_bps,
        now_ms,
    )?;

    let (_, next_end) = advance_billing_period(
        sub.anchor_day,
        sub.next_billing_at_ms,
        sub.timezone_offset_secs,
        sub.billing_interval,
        sub.interval_count,
        sub.follow_calendar_months,
    )?;

    let inv_num = PlatformCycleRepository::allocate_next_doc_number(
        store,
        ctrl.seller_gstin.as_deref(),
        if bill.total_minor == Paise::ZERO { "BOS" } else { "BIL" },
        now_ms,
        now_ms,
    )
    .await?;

    let cyc_id = PlatformCycleId::new();
    let due_at = if sub.b2b_net_terms_days > 0 {
        sub.next_billing_at_ms
            .checked_add(
                i64::from(sub.b2b_net_terms_days) * storeos_mod_common::billing_math::DAY_MS,
            )
            .ok_or(EngineError::MathOverflow)?
    } else {
        sub.next_billing_at_ms
    };
    let charge_mode = if bill.total_minor == Paise::ZERO {
        if credit_applied > 0 {
            PlatformChargeMode::CreditSettled
        } else {
            PlatformChargeMode::FreeZero
        }
    } else if sub.b2b_net_terms_days > 0 {
        PlatformChargeMode::B2bNetTerms
    } else {
        PlatformChargeMode::MitAutopay
    };

    let cyc = PlatformCycleDto {
        id: cyc_id.clone(),
        shop_id: sub.shop_id.clone(),
        subscription_id: sub.id.clone(),
        cycle_number: cyc_num,
        cycle_kind: PlatformCycleKind::Renewal,
        idempotency_key: idem,
        status: PlatformCycleStatus::PreDebitNotified,
        period_start_ms: sub.next_billing_at_ms,
        period_end_ms: next_end,
        due_at_ms: due_at,
        pre_debit_notified_at_ms: Some(now_ms),
        charge_mode,
        fallback_cit_reason: None,
        currency_code: sub.currency_code,
        base_minor,
        overage_minor,
        receivable_collected_minor: receivable_collected,
        discount_minor,
        proration_credit_applied_minor: Paise(credit_applied),
        late_fee_minor: Paise::ZERO,
        taxable_minor: bill.taxable_minor,
        cgst_minor: bill.cgst_minor,
        sgst_minor: bill.sgst_minor,
        igst_minor: bill.igst_minor,
        round_off_minor: bill.round_off_minor,
        total_due_minor: bill.total_minor,
        amount_paid_minor: Paise::ZERO,
        credit_generated_minor: Paise::ZERO,
        payment_collection_id: None,
        provider_payment_ref: None,
        attempt_count: 0,
        next_retry_at_ms: None,
        last_error_code: None,
        paid_at_ms: None,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let inv = PlatformInvoiceDto {
        id: PlatformInvoiceId::new(),
        shop_id: sub.shop_id.clone(),
        subscription_id: Some(sub.id.clone()),
        cycle_id: Some(cyc_id.clone()),
        wallet_entry_id: None,
        invoice_number: inv_num,
        doc_kind: bill.doc_kind,
        sac_code: plan.sac_code.clone(),
        gst_treatment: sub.gst_treatment,
        supply_type: bill.supply_type,
        currency_code: sub.currency_code,
        inr_equiv_total_paise: bill.inr_equiv_total_paise,
        fx_rate_bps: bill.fx_rate_bps,
        seller_state_code: ctrl.seller_state_code.clone(),
        seller_gstin: ctrl.seller_gstin.clone(),
        buyer_state_code: sub.buyer_state_code.clone(),
        buyer_country_code: sub.buyer_country_code.clone(),
        buyer_gstin: sub.buyer_gstin.clone(),
        lines: bill.lines,
        taxable_minor: bill.taxable_minor,
        cgst_minor: bill.cgst_minor,
        sgst_minor: bill.sgst_minor,
        igst_minor: bill.igst_minor,
        round_off_minor: bill.round_off_minor,
        late_fee_minor: Paise::ZERO,
        total_minor: bill.total_minor,
        outstanding_minor: bill.total_minor,
        credited_minor: Paise::ZERO,
        status: "ISSUED".to_string(),
        issued_at_ms: now_ms,
        due_at_ms: due_at,
        paid_at_ms: None,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let expected_sub_v = sub.version;
    sub.pre_debit_notify_at_ms = None;
    sub.receivable_balance_minor = Paise::ZERO;
    sub.updated_at_ms = now_ms;

    let mut stmts = Vec::with_capacity(4);
    stmts.push(PlatformSubscriptionRepository::update_subscription_stmt(
        sub,
        expected_sub_v,
    )?);
    if let Some(mut w) = wallet_opt
        && overage_minor.0 > 0
    {
        let wv = w.version;
        w.current_period_overage_minor = Paise::ZERO;
        w.updated_at_ms = now_ms;
        stmts.push(PlatformWalletRepository::update_wallet_balances_stmt(&w, wv));
    }
    stmts.push(PlatformCycleRepository::insert_cycle_stmt(&cyc));
    stmts.push(PlatformCycleRepository::insert_invoice_stmt(&inv)?);

    let audit = make_audit_event(
        ctx,
        &sub.shop_id,
        "platform_cycle.pre_debit_notified",
        format!("RBI >=24h pre-debit notice issued for cycle #{}", cyc.cycle_number),
        json!({ "cycle_id": cyc.id, "total_due_minor": cyc.total_due_minor.0 }),
        now_ms,
    );
    commit_pb_statements(
        store,
        sink,
        ctx,
        stmts,
        Some(audit),
        PlatformBillingEvent::PreDebitDue {
            subscription_id: sub.id.clone(),
            cycle_id: cyc.id.clone(),
            amount_minor: cyc.total_due_minor,
            currency: cyc.currency_code,
            debit_at_ms: sub.next_billing_at_ms,
        },
        now_ms,
    )
    .await?;
    Ok(cyc)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn dispatch_cycle_charge_or_fallback(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    ctrl: &PlatformGlobalControlsDto,
    sub: &mut TenantPlatformSubscriptionDto,
    cyc: &mut PlatformCycleDto,
    now_ms: i64,
    summary: &mut PlatformSweepSummary,
) -> Result<(), EngineError> {
    let plan = &sub.plan_snapshot;
    let require_rbi = plan
        .require_rbi_pre_debit
        .unwrap_or(ctrl.default_require_rbi_pre_debit);
    if require_rbi && cyc.total_due_minor.0 > 0 {
        let notified_at = cyc.pre_debit_notified_at_ms.unwrap_or(now_ms);
        if now_ms < notified_at + MIN_RBI_PRE_DEBIT_LEAD_HOURS * HOUR_MS {
            return Ok(());
        }
    }

    let sub_ver = sub.version;
    let cyc_ver = cyc.version;

    // Zero due / settled by credit -> Paid immediately!
    if cyc.total_due_minor == Paise::ZERO {
        validate_cycle_transition(cyc.status, PlatformCycleStatus::Paid)?;
        cyc.status = PlatformCycleStatus::Paid;
        cyc.paid_at_ms = Some(now_ms);
        cyc.updated_at_ms = now_ms;
        sub.state = PlatformSubscriptionState::Active;
        sub.current_period_start_ms = cyc.period_start_ms;
        sub.current_period_end_ms = cyc.period_end_ms;
        sub.next_billing_at_ms = cyc.period_end_ms;
        sub.pre_debit_notify_at_ms = compute_pre_debit_at_ms(ctrl, plan, cyc.period_end_ms);
        sub.credit_balance_minor = Paise(
            sub.credit_balance_minor
                .0
                .saturating_sub(cyc.proration_credit_applied_minor.0),
        );
        sub.remaining_intro_cycles = sub.remaining_intro_cycles.saturating_sub(1);
        sub.remaining_coupon_cycles = sub.remaining_coupon_cycles.saturating_sub(1);
        sub.updated_at_ms = now_ms;

        let mut stmts = vec![
            PlatformCycleRepository::update_cycle_stmt(cyc, cyc_ver),
            PlatformSubscriptionRepository::update_subscription_stmt(sub, sub_ver)?,
        ];
        if let Some(mut inv) =
            PlatformCycleRepository::find_invoice_by_cycle(store, &sub.shop_id, &cyc.id).await?
        {
            let iv = inv.version;
            inv.outstanding_minor = Paise::ZERO;
            inv.status = "PAID".to_string();
            inv.paid_at_ms = Some(now_ms);
            inv.updated_at_ms = now_ms;
            stmts.push(PlatformCycleRepository::update_invoice_settlement_stmt(&inv, iv));
        }
        commit_pb_statements(
            store,
            sink,
            ctx,
            stmts,
            None,
            PlatformBillingEvent::CyclePaid {
                subscription_id: sub.id.clone(),
                cycle_id: cyc.id.clone(),
                amount_minor: Paise::ZERO,
                currency: cyc.currency_code,
            },
            now_ms,
        )
        .await?;
        sync_store_subscription_state(store_db, sink, ctx, &sub.shop_id, PlatformSubscriptionState::Active, now_ms).await?;
        return Ok(());
    }

    // B2B Net Terms: stay PaymentPending until `due_at_ms`!
    if cyc.charge_mode == PlatformChargeMode::B2bNetTerms && now_ms < cyc.due_at_ms {
        return Ok(());
    }

    let mandate_opt = match sub.mandate_id {
        Some(ref mid) => PlatformMandateRepository::find_mandate_by_id(store, &sub.shop_id, mid).await?,
        None => None,
    };
    let afa_limit = plan
        .auto_debit_afa_limit_minor
        .unwrap_or(ctrl.default_auto_debit_afa_limit_minor);
    let mit_check = if cyc.charge_mode == PlatformChargeMode::B2bNetTerms {
        Err("B2B_NET_TERMS_AWAITING_WIRE")
    } else {
        evaluate_mit_eligibility(mandate_opt.as_ref(), cyc.total_due_minor, afa_limit, now_ms)
    };

    match mit_check {
        Ok(()) => {
            validate_cycle_transition(cyc.status, PlatformCycleStatus::ChargingMit)?;
            cyc.status = PlatformCycleStatus::ChargingMit;
            cyc.charge_mode = PlatformChargeMode::MitAutopay;
            cyc.fallback_cit_reason = None;
            cyc.updated_at_ms = now_ms;
            summary.mit_charged += 1;
        }
        Err(reason) => {
            validate_cycle_transition(cyc.status, PlatformCycleStatus::AwaitingCustomerAction)?;
            cyc.status = PlatformCycleStatus::AwaitingCustomerAction;
            cyc.charge_mode = PlatformChargeMode::CitCheckout;
            cyc.fallback_cit_reason = Some(reason.to_string());
            cyc.updated_at_ms = now_ms;
            summary.cit_fallback += 1;
        }
    }

    let stmt = PlatformCycleRepository::update_cycle_stmt(cyc, cyc_ver);
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        None,
        (
            "platform_billing.cycle_dispatched",
            json!({ "cycle_id": cyc.id, "status": cyc.status.as_str(), "mode": cyc.charge_mode.as_str() }),
        ),
        now_ms,
    )
    .await?;
    let _ = validate_subscription_transition(sub.state, sub.state);
    let _ = BillingInterval::Month;
    Ok(())
}
