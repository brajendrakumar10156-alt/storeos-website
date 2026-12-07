//! Initial cycle, setup-fee, trial, GST invoice & 15-min checkout challenge builders (`service_lifecycle_init_artifacts.rs`).

use crate::engine_tax_invoice::{compute_subscription_bill, compute_synthetic_charge_bill};
use crate::models::{
    CycleKind, CycleStatus, PlanItemKind, SubscriptionCryptoKeys, SubscriptionItemDto,
    SubscriptionPlanDto, SubscriptionStatus, PORTAL_SECRET_TTL_MS,
};
use crate::models_ops::{
    ChargeMode, SubscriptionCycleDto, SubscriptionInvoiceDto, SubscriptionInvoiceStatus,
};
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service::{compute_portal_secret_hmac, ResolvedTaxPartyContext};
use storeos_kernel::db::SqlStore;
use storeos_kernel::security::auth_tokens::random_hex;
use storeos_kernel::types::{
    EngineError, Paise, PaymentId, RequestContext, SecretString, SubscriptionCycleId,
    SubscriptionId, SubscriptionInvoiceId, SubscriptionItemId,
};
use storeos_mod_common::billing_math::DAY_MS;

pub(crate) struct InitialArtifacts {
    pub sub_status: SubscriptionStatus,
    pub completed_cycles: u32,
    pub last_billed_at_ms: Option<i64>,
    pub cycle: Option<SubscriptionCycleDto>,
    pub invoice: Option<SubscriptionInvoiceDto>,
    pub portal_plain: Option<String>,
    pub portal_hmac: Option<String>,
    pub portal_exp: Option<i64>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_initial_artifacts(
    store: &dyn SqlStore, ctx: &RequestContext, keys: &SubscriptionCryptoKeys,
    sub_id: &SubscriptionId, plan: &SubscriptionPlanDto, items: &[SubscriptionItemDto],
    tax_ctx: &ResolvedTaxPartyContext, initial_payment_id: Option<PaymentId>,
    provider_payment_ref: Option<String>, invoice_prefix: &str, tz_offset_secs: i32,
    period_start: i64, period_end: i64, now_ms: i64,
) -> Result<InitialArtifacts, EngineError> {
    if plan.trial_days > 0 && plan.setup_fee_minor.0 == 0 {
        return Ok(InitialArtifacts {
            sub_status: SubscriptionStatus::Trialing,
            completed_cycles: 0,
            last_billed_at_ms: None,
            cycle: Some(SubscriptionCycleDto {
                id: SubscriptionCycleId::new(),
                shop_id: ctx.shop_id.clone(),
                subscription_id: sub_id.clone(),
                cycle_number: 1,
                cycle_kind: CycleKind::Trial,
                idempotency_key: format!("sub_cyc:{sub_id}:1"),
                status: CycleStatus::Paid,
                period_start_ms: period_start,
                period_end_ms: period_end,
                due_at_ms: now_ms,
                pre_debit_notified_at_ms: None,
                pre_debit_notification_id: None,
                charge_mode: ChargeMode::FreeTrial,
                fallback_cit_reason: None,
                currency_code: plan.currency_code,
                subtotal_minor: Paise::ZERO,
                discount_minor: Paise::ZERO,
                proration_credit_applied_minor: Paise::ZERO,
                late_fee_minor: Paise::ZERO,
                taxable_minor: Paise::ZERO,
                cgst_minor: Paise::ZERO,
                sgst_minor: Paise::ZERO,
                igst_minor: Paise::ZERO,
                cess_minor: Paise::ZERO,
                round_off_minor: 0,
                total_due_minor: Paise::ZERO,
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
                paid_at_ms: Some(now_ms),
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            }),
            invoice: None,
            portal_plain: None,
            portal_hmac: None,
            portal_exp: None,
        });
    }
    let bill = if plan.trial_days > 0 {
        compute_synthetic_charge_bill(
            &ctx.shop_id, sub_id, plan.primary_product_id.clone(), "Setup Fee",
            &plan.hsn_sac_code, plan.is_service, plan.gst_rate_bps, plan.setup_fee_minor,
            plan.tax_inclusive, &tax_ctx.seller_state_code, &tax_ctx.buyer_state_code,
            tax_ctx.force_zero_gst, Paise::ZERO,
        )?
    } else {
        let mut bill_items = items.to_vec();
        if plan.setup_fee_minor.0 > 0 {
            bill_items.push(SubscriptionItemDto {
                id: SubscriptionItemId::new(),
                shop_id: ctx.shop_id.clone(),
                subscription_id: sub_id.clone(),
                plan_item_id: None,
                item_kind: PlanItemKind::BaseItem,
                product_id: plan.primary_product_id.clone(),
                variant_id: None,
                title: "One-Time Setup Fee".into(),
                hsn_sac_code: plan.hsn_sac_code.clone(),
                is_service: plan.is_service,
                qty: 1,
                unit_amount_minor: plan.setup_fee_minor,
                gst_rate_bps: plan.gst_rate_bps,
                is_active: true,
            });
        }
        compute_subscription_bill(
            &bill_items, plan.subscribe_discount_bps, plan.tax_inclusive,
            &tax_ctx.seller_state_code, &tax_ctx.buyer_state_code,
            tax_ctx.force_zero_gst, 0, Paise::ZERO,
        )?
    };
    let settled_now = initial_payment_id.is_some() || bill.total_due_minor.0 == 0;
    let (sub_status, completed_cycles, last_billed_at_ms, st_cyc, st_inv, paid_ts, p_plain, p_hmac, p_exp) =
        if settled_now {
            let ss = if plan.trial_days > 0 { SubscriptionStatus::Trialing } else { SubscriptionStatus::Active };
            let cc = u32::from(plan.trial_days == 0);
            (ss, cc, Some(now_ms), CycleStatus::Paid, SubscriptionInvoiceStatus::Paid, Some(now_ms), None, None, None)
        } else {
            let raw_sec = random_hex(24)?;
            let sec_obj = SecretString::new(&raw_sec);
            let h = compute_portal_secret_hmac(keys, &ctx.shop_id, sub_id, &sec_obj)?;
            let ss = if plan.trial_days > 0 { SubscriptionStatus::Trialing } else { SubscriptionStatus::Incomplete };
            (ss, 0, None, CycleStatus::AwaitingCustomerAction, SubscriptionInvoiceStatus::Issued, None, Some(raw_sec), Some(h), Some(now_ms + PORTAL_SECRET_TTL_MS))
        };
    let cyc_id = SubscriptionCycleId::new();
    let inv_num = SubscriptionCycleRepository::allocate_next_invoice_number(
        store, &ctx.shop_id, invoice_prefix, now_ms, tz_offset_secs, now_ms,
    )
    .await?;
    let cycle = SubscriptionCycleDto {
        id: cyc_id.clone(),
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub_id.clone(),
        cycle_number: 1,
        cycle_kind: CycleKind::Initial,
        idempotency_key: format!("sub_cyc:{sub_id}:1"),
        status: st_cyc,
        period_start_ms: period_start,
        period_end_ms: period_end,
        due_at_ms: now_ms,
        pre_debit_notified_at_ms: None,
        pre_debit_notification_id: None,
        charge_mode: ChargeMode::CitCheckout,
        fallback_cit_reason: None,
        currency_code: plan.currency_code,
        subtotal_minor: bill.subtotal_minor,
        discount_minor: bill.discount_minor,
        proration_credit_applied_minor: Paise::ZERO,
        late_fee_minor: Paise::ZERO,
        taxable_minor: bill.taxable_minor,
        cgst_minor: bill.cgst_minor,
        sgst_minor: bill.sgst_minor,
        igst_minor: bill.igst_minor,
        cess_minor: bill.cess_minor,
        round_off_minor: bill.round_off_minor,
        total_due_minor: bill.total_due_minor,
        amount_paid_minor: if settled_now { bill.total_due_minor } else { Paise::ZERO },
        credit_generated_minor: Paise::ZERO,
        payment_collection_id: None,
        payment_session_id: None,
        payment_id: initial_payment_id,
        provider_payment_ref,
        external_invoice_id: None,
        order_id: None,
        gst_invoice_id: None,
        attempt_count: u32::from(settled_now),
        next_retry_at_ms: None,
        last_error_code: None,
        last_error_message: None,
        paid_at_ms: paid_ts,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let invoice = SubscriptionInvoiceDto {
        id: SubscriptionInvoiceId::new(),
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub_id.clone(),
        cycle_id: cyc_id,
        invoice_number: inv_num,
        status: st_inv,
        issued_at_ms: now_ms,
        due_at_ms: now_ms + i64::from(plan.days_until_due) * DAY_MS,
        paid_at_ms: paid_ts,
        currency_code: plan.currency_code,
        supply_type: bill.supply_type.to_string(),
        seller_state_code: tax_ctx.seller_state_code.clone(),
        buyer_state_code: tax_ctx.buyer_state_code.clone(),
        seller_gstin: tax_ctx.seller_gstin.clone(),
        buyer_gstin: tax_ctx.buyer_gstin.clone(),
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
        outstanding_minor: if settled_now { Paise::ZERO } else { bill.total_due_minor },
        credit_note_total_minor: Paise::ZERO,
        order_id: None,
        gst_invoice_id: None,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    Ok(InitialArtifacts {
        sub_status,
        completed_cycles,
        last_billed_at_ms,
        cycle: Some(cycle),
        invoice: Some(invoice),
        portal_plain: p_plain,
        portal_hmac: p_hmac,
        portal_exp: p_exp,
    })
}
