//! Plan Switching (with Cross-Cadence Reset & Over-Limit Downgrade Guard) & Estimate Preview.

use crate::engine_quotas::resolve_effective_quota_limit;
use crate::engine_tax_invoice::compute_gst_invoice_bill;
use crate::inputs::SwitchTenantPlanInput;
use crate::models::{
    PlatformChargeMode, PlatformCycleKind, PlatformCycleStatus, PlatformPlanDto,
    PlatformSubscriptionState, TenantEntitlementOverridesDto, TenantPlatformSubscriptionDto,
};
use crate::models_ops::{PlanSwitchEstimateDto, PlatformCycleDto, PlatformInvoiceDto};
use crate::repository::PlatformBillingRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::repository_wallets::PlatformWalletRepository;
use crate::service_helpers::{
    active_lut_tuple, commit_pb_statements, guard_tenant_self_serve, make_audit_event,
    resolve_plan_price_for_currency,
};
use crate::service_lifecycle_init::{
    compute_pre_debit_at_ms, resolve_plan_for_sub, sync_store_subscription_state,
};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{
    Actor, EngineError, Paise, PlatformCycleId, PlatformInvoiceId, RequestContext, ShopId,
};
use storeos_mod_common::{compute_proration_delta, resolve_initial_billing_cycle};

fn compute_switch_numbers(
    sub: &TenantPlatformSubscriptionDto,
    target_price: Paise,
    target: &PlatformPlanDto,
    switch_at_ms: i64,
) -> Result<(bool, Paise, Paise, i64), EngineError> {
    let cross_cadence_reset = sub.billing_interval != target.billing_interval
        || sub.interval_count != target.interval_count
        || sub.follow_calendar_months != target.follow_calendar_months;

    if sub.state != PlatformSubscriptionState::Active
        || sub.current_period_end_ms <= sub.current_period_start_ms
    {
        return Ok((cross_cadence_reset, Paise::ZERO, target_price, target_price.0));
    }

    if cross_cadence_reset {
        let pr = compute_proration_delta(
            sub.contracted_price_minor,
            Paise::ZERO,
            sub.current_period_start_ms,
            switch_at_ms,
            sub.current_period_end_ms,
        )?;
        let net = target_price
            .0
            .checked_sub(pr.unused_old_credit_minor.0)
            .ok_or(EngineError::MathOverflow)?;
        Ok((true, pr.unused_old_credit_minor, target_price, net))
    } else {
        let pr = compute_proration_delta(
            sub.contracted_price_minor,
            target_price,
            sub.current_period_start_ms,
            switch_at_ms,
            sub.current_period_end_ms,
        )?;
        Ok((
            false,
            pr.unused_old_credit_minor,
            pr.remaining_new_cost_minor,
            pr.net_delta_minor,
        ))
    }
}

async fn check_downgrade_quota_guard(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    target: &PlatformPlanDto,
    overrides: Option<&TenantEntitlementOverridesDto>,
) -> Result<(), EngineError> {
    let usage_rows = PlatformWalletRepository::list_usage_periods_for_shop(store, shop_id).await?;
    for (resource_key, _period_key, used_units, _) in usage_rows {
        let new_cap = resolve_effective_quota_limit(target, overrides, &resource_key);
        if new_cap >= 0 && used_units > new_cap {
            return Err(EngineError::Validation {
                code: "DOWNGRADE_QUOTA_EXCEEDED",
                message: format!(
                    "Current usage ({used_units}) for '{resource_key}' exceeds target plan limit ({new_cap})"
                ),
            });
        }
    }
    Ok(())
}

pub async fn preview_plan_switch_estimate(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    shop_id: &ShopId,
    target_plan_key: &str,
    target_plan_version: Option<i64>,
    switch_at_ms: i64,
) -> Result<PlanSwitchEstimateDto, EngineError> {
    guard_tenant_self_serve(ctx, shop_id, "platform_subscription", "read")?;
    let sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })?;
    let target = resolve_plan_for_sub(store, target_plan_key, target_plan_version).await?;
    let (catalog_price, _) = resolve_plan_price_for_currency(&target, sub.currency_code);
    let (cross_cadence_reset, unused_old_credit_minor, new_charge_before_credit_minor, net_delta_minor) =
        compute_switch_numbers(&sub, catalog_price, &target, switch_at_ms)?;

    let (tax_delta_minor, total_payable_now_minor, credit_issued_minor) = if net_delta_minor > 0 {
        let after_wallet_credit = net_delta_minor.saturating_sub(sub.credit_balance_minor.0).max(0);
        let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, switch_at_ms).await?;
        let bill = compute_gst_invoice_bill(
            sub.currency_code,
            &target.display_name,
            &target.sac_code,
            Paise(after_wallet_credit),
            target.gst_rate_bps,
            target.tax_inclusive,
            sub.gst_treatment,
            &ctrl.seller_state_code,
            &sub.buyer_country_code,
            &sub.buyer_state_code,
            active_lut_tuple(&ctrl),
            ctrl.usd_inr_effective_rate_bps,
            switch_at_ms,
        )?;
        let tax_sum = bill
            .cgst_minor
            .0
            .saturating_add(bill.sgst_minor.0)
            .saturating_add(bill.igst_minor.0);
        (tax_sum, bill.total_minor, Paise::ZERO)
    } else {
        (0, Paise::ZERO, Paise((-net_delta_minor).max(0)))
    };

    Ok(PlanSwitchEstimateDto {
        shop_id: shop_id.clone(),
        from_plan_key: sub.plan_key,
        to_plan_key: target.plan_key,
        cross_cadence_reset,
        unused_old_credit_minor,
        new_charge_before_credit_minor,
        net_delta_minor,
        tax_delta_minor,
        total_payable_now_minor,
        credit_issued_minor,
    })
}

pub async fn switch_tenant_plan(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SwitchTenantPlanInput,
    now_ms: i64,
) -> Result<(TenantPlatformSubscriptionDto, Option<PlatformCycleDto>), EngineError> {
    guard_tenant_self_serve(ctx, &input.shop_id, "platform_subscription", "update")?;
    let is_admin = matches!(ctx.actor, Actor::PlatformAdmin { .. });
    if !is_admin && input.override_price_minor.is_some() {
        return Err(EngineError::Forbidden {
            resource: "platform_subscription".to_string(),
            operation: "price_override_requires_admin".to_string(),
        });
    }
    let mut sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, &input.shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: input.shop_id.to_string(),
        })?;
    if sub.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: "Subscription version mismatch".to_string(),
        });
    }
    if !matches!(
        sub.state,
        PlatformSubscriptionState::Active | PlatformSubscriptionState::Trial
    ) {
        return Err(EngineError::InvalidStateTransition {
            entity: "tenant_platform_subscription",
            from: sub.state.as_str().to_string(),
            to: "PLAN_SWITCH".to_string(),
        });
    }

    let target = resolve_plan_for_sub(store, &input.target_plan_key, input.target_plan_version).await?;
    if !target.is_active || (!is_admin && (!target.is_public || target.is_legacy_only)) {
        return Err(EngineError::Forbidden {
            resource: "platform_plan".to_string(),
            operation: "target_plan_unavailable".to_string(),
        });
    }

    let overrides = PlatformSubscriptionRepository::find_overrides_by_shop(store, &input.shop_id).await?;
    if !input.allow_over_limit_downgrade || !is_admin {
        check_downgrade_quota_guard(store, &input.shop_id, &target, overrides.as_ref()).await?;
    }

    let (catalog_price, _) = resolve_plan_price_for_currency(&target, sub.currency_code);
    let target_price = input.override_price_minor.unwrap_or(catalog_price);
    target_price.validate_d1_safe()?;

    let (cross_cadence_reset, unused_old_credit_minor, _new_cost, net_delta_minor) =
        compute_switch_numbers(&sub, target_price, &target, input.switch_at_ms)?;
    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;

    let mut stmts = Vec::with_capacity(4);
    let mut proration_cycle = None;
    let old_key = sub.plan_key.clone();

    if net_delta_minor > 0 {
        let credit_used = sub.credit_balance_minor.0.min(net_delta_minor);
        sub.credit_balance_minor = Paise(sub.credit_balance_minor.0.saturating_sub(credit_used));
        let cash_base = Paise(net_delta_minor.saturating_sub(credit_used));
        let bill = compute_gst_invoice_bill(
            sub.currency_code,
            "Plan Switch Proration",
            &target.sac_code,
            cash_base,
            target.gst_rate_bps,
            target.tax_inclusive,
            sub.gst_treatment,
            &ctrl.seller_state_code,
            &sub.buyer_country_code,
            &sub.buyer_state_code,
            active_lut_tuple(&ctrl),
            ctrl.usd_inr_effective_rate_bps,
            now_ms,
        )?;
        let inv_num = PlatformCycleRepository::allocate_next_doc_number(
            store, ctrl.seller_gstin.as_deref(), "BIL", now_ms, now_ms,
        )
        .await?;
        let next_num = PlatformCycleRepository::next_cycle_number(store, &sub.shop_id, &sub.id).await?;
        let cyc_id = PlatformCycleId::new();
        let paid = input.immediate_charge_settled || bill.total_minor == Paise::ZERO;
        let cyc = PlatformCycleDto {
            id: cyc_id.clone(),
            shop_id: sub.shop_id.clone(),
            subscription_id: sub.id.clone(),
            cycle_number: next_num,
            cycle_kind: PlatformCycleKind::ProrationDelta,
            idempotency_key: format!("sw:{}:{}:{}", sub.id, next_num, input.switch_at_ms),
            status: if paid { PlatformCycleStatus::Paid } else { PlatformCycleStatus::PaymentPending },
            period_start_ms: input.switch_at_ms,
            period_end_ms: sub.current_period_end_ms,
            due_at_ms: now_ms,
            pre_debit_notified_at_ms: None,
            charge_mode: PlatformChargeMode::CitCheckout,
            fallback_cit_reason: None,
            currency_code: sub.currency_code,
            base_minor: cash_base,
            overage_minor: Paise::ZERO,
            receivable_collected_minor: Paise::ZERO,
            discount_minor: Paise::ZERO,
            proration_credit_applied_minor: Paise(credit_used),
            late_fee_minor: Paise::ZERO,
            taxable_minor: bill.taxable_minor,
            cgst_minor: bill.cgst_minor,
            sgst_minor: bill.sgst_minor,
            igst_minor: bill.igst_minor,
            round_off_minor: bill.round_off_minor,
            total_due_minor: bill.total_minor,
            amount_paid_minor: if paid { bill.total_minor } else { Paise::ZERO },
            credit_generated_minor: unused_old_credit_minor,
            payment_collection_id: None,
            provider_payment_ref: input.payment_ref.clone(),
            attempt_count: 0,
            next_retry_at_ms: None,
            last_error_code: None,
            paid_at_ms: if paid { Some(now_ms) } else { None },
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        let inv = PlatformInvoiceDto {
            id: PlatformInvoiceId::new(),
            shop_id: sub.shop_id.clone(),
            subscription_id: Some(sub.id.clone()),
            cycle_id: Some(cyc_id),
            wallet_entry_id: None,
            invoice_number: inv_num,
            doc_kind: bill.doc_kind,
            sac_code: target.sac_code.clone(),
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
            outstanding_minor: if paid { Paise::ZERO } else { bill.total_minor },
            credited_minor: Paise::ZERO,
            status: if paid { "PAID".to_string() } else { "ISSUED".to_string() },
            issued_at_ms: now_ms,
            due_at_ms: now_ms,
            paid_at_ms: if paid { Some(now_ms) } else { None },
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        stmts.push(PlatformCycleRepository::insert_cycle_stmt(&cyc));
        stmts.push(PlatformCycleRepository::insert_invoice_stmt(&inv)?);
        proration_cycle = Some(cyc);
    } else if net_delta_minor < 0 {
        sub.credit_balance_minor = Paise(
            sub.credit_balance_minor
                .0
                .checked_add(-net_delta_minor)
                .ok_or(EngineError::MathOverflow)?,
        );
    }

    if cross_cadence_reset && sub.state == PlatformSubscriptionState::Active {
        let (ad, ps, pe) = resolve_initial_billing_cycle(
            target.anchor_day_policy,
            target.custom_anchor_day,
            input.switch_at_ms,
            sub.timezone_offset_secs,
            target.billing_interval,
            target.interval_count,
            target.follow_calendar_months,
        )?;
        sub.anchor_day = ad;
        sub.current_period_start_ms = ps;
        sub.current_period_end_ms = pe;
        sub.next_billing_at_ms = pe;
        sub.pre_debit_notify_at_ms = compute_pre_debit_at_ms(&ctrl, &target, pe);
    }

    sub.plan_id = target.id.clone();
    sub.plan_key = target.plan_key.clone();
    sub.plan_version = target.plan_version;
    sub.billing_interval = target.billing_interval;
    sub.interval_count = target.interval_count;
    sub.follow_calendar_months = target.follow_calendar_months;
    sub.contracted_price_minor = target_price;
    sub.plan_snapshot = target;
    sub.tax_inclusive = sub.plan_snapshot.tax_inclusive;
    sub.updated_at_ms = now_ms;

    stmts.push(PlatformSubscriptionRepository::update_subscription_stmt(
        &sub,
        input.expected_version,
    )?);
    let audit = make_audit_event(
        ctx,
        &sub.shop_id,
        "platform_subscription.plan_switched",
        format!("Switched plan '{old_key}' -> '{}' (net delta {net_delta_minor})", sub.plan_key),
        json!({ "from": old_key, "to": sub.plan_key, "net_delta_minor": net_delta_minor }),
        now_ms,
    );
    commit_pb_statements(
        store,
        sink,
        ctx,
        stmts,
        Some(audit),
        PlatformBillingEvent::PlanSwitched {
            subscription_id: sub.id.clone(),
            from_plan_key: old_key,
            to_plan_key: sub.plan_key.clone(),
            proration_delta_minor: net_delta_minor,
        },
        now_ms,
    )
    .await?;
    sync_store_subscription_state(store_db, sink, ctx, &sub.shop_id, sub.state, now_ms).await?;

    let updated = PlatformSubscriptionRepository::find_subscription_by_shop(store, &sub.shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: sub.shop_id.to_string(),
        })?;
    Ok((updated, proration_cycle))
}
