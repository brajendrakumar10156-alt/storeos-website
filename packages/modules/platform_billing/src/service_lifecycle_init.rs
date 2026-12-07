//! Shared onboarding artifact builder, Store subscription_state sync & plan/RBI helpers.

use crate::engine_tax_invoice::compute_gst_invoice_bill;
use crate::models::{
    PlatformChargeMode, PlatformCryptoKeys, PlatformCycleKind, PlatformCycleStatus,
    PlatformGlobalControlsDto, PlatformGstTreatment, PlatformPlanDto, PlatformSubscriptionState,
    PORTAL_SECRET_TTL_MS,
};
use crate::models_ops::{PlatformCycleDto, PlatformInvoiceDto};
use crate::repository::PlatformBillingRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::service_helpers::active_lut_tuple;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, Paise, PlatformCycleId, PlatformInvoiceId,
    PlatformSubscriptionId, RequestContext, ShopId, UlidId,
};
use storeos_mod_common::billing_math::DAY_MS;
use storeos_mod_common::compute_rbi_pre_debit_at_ms;
use storeos_store::StoreService;

pub(crate) struct InitialArtifacts {
    pub(crate) sub_state: PlatformSubscriptionState,
    pub(crate) cycle: Option<PlatformCycleDto>,
    pub(crate) invoice: Option<PlatformInvoiceDto>,
    pub(crate) plain_secret: Option<String>,
    pub(crate) secret_hmac: Option<String>,
    pub(crate) secret_exp: Option<i64>,
    pub(crate) stmts: Vec<SqlStmt>,
}

pub(crate) async fn sync_store_subscription_state(
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    shop_id: &ShopId,
    state: PlatformSubscriptionState,
    now_ms: i64,
) -> Result<(), EngineError> {
    let Some(sdb) = store_db else {
        return Ok(());
    };
    let sys_ctx = RequestContext::try_new(
        shop_id.clone(),
        Actor::SystemJob {
            shop_id: Some(shop_id.clone()),
            job_name: "platform_billing.state_sync".to_string(),
        },
        ctx.default_currency,
        state.to_store_subscription_state(),
    )?;
    let _ = StoreService::sync_platform_subscription_state(
        sdb,
        sink,
        &sys_ctx,
        shop_id,
        state.to_store_subscription_state(),
        now_ms,
    )
    .await?;
    Ok(())
}

pub(crate) fn compute_pre_debit_at_ms(
    ctrl: &PlatformGlobalControlsDto,
    plan: &PlatformPlanDto,
    next_billing_at_ms: i64,
) -> Option<i64> {
    let require = plan
        .require_rbi_pre_debit
        .unwrap_or(ctrl.default_require_rbi_pre_debit);
    if !require {
        return None;
    }
    let lead = plan
        .pre_debit_lead_hours
        .unwrap_or(ctrl.default_pre_debit_lead_hours);
    compute_rbi_pre_debit_at_ms(next_billing_at_ms, lead).ok()
}

pub(crate) async fn resolve_plan_for_sub(
    store: &dyn SqlStore,
    plan_key: &str,
    plan_version: Option<i64>,
) -> Result<PlatformPlanDto, EngineError> {
    let clean_key = plan_key.trim().to_ascii_lowercase();
    let plan = match plan_version {
        Some(v) => PlatformBillingRepository::find_plan_by_key_and_version(store, &clean_key, v).await?,
        None => PlatformBillingRepository::find_latest_plan_by_key(store, &clean_key).await?,
    };
    plan.ok_or_else(|| EngineError::NotFound {
        entity: "platform_plan".to_string(),
        id: clean_key,
    })
}

pub(crate) struct BuildInitialCtx<'a> {
    pub(crate) store: &'a dyn SqlStore,
    pub(crate) keys: &'a PlatformCryptoKeys,
    pub(crate) ctrl: &'a PlatformGlobalControlsDto,
    pub(crate) shop_id: &'a ShopId,
    pub(crate) sub_id: &'a PlatformSubscriptionId,
    pub(crate) plan: &'a PlatformPlanDto,
    pub(crate) currency: CurrencyCode,
    pub(crate) gst_treatment: PlatformGstTreatment,
    pub(crate) buyer_country: &'a str,
    pub(crate) buyer_state: &'a str,
    pub(crate) buyer_gstin: Option<&'a str>,
    pub(crate) eff_trial_days: u32,
    pub(crate) b2b_terms: u32,
    pub(crate) gross_cycle_base: Paise,
    pub(crate) discount_minor: Paise,
    pub(crate) period_start: i64,
    pub(crate) period_end: i64,
    pub(crate) idempotency_key: &'a str,
    pub(crate) now_ms: i64,
}

pub(crate) async fn build_initial_artifacts(
    p: BuildInitialCtx<'_>,
) -> Result<InitialArtifacts, EngineError> {
    let mut stmts = Vec::with_capacity(2);
    if p.eff_trial_days > 0 {
        let tr_cycle = PlatformCycleDto {
            id: PlatformCycleId::new(),
            shop_id: p.shop_id.clone(),
            subscription_id: p.sub_id.clone(),
            cycle_number: 1,
            cycle_kind: PlatformCycleKind::Trial,
            idempotency_key: p.idempotency_key.to_string(),
            status: PlatformCycleStatus::Paid,
            period_start_ms: p.period_start,
            period_end_ms: p.period_end,
            due_at_ms: p.now_ms,
            pre_debit_notified_at_ms: None,
            charge_mode: PlatformChargeMode::FreeZero,
            fallback_cit_reason: None,
            currency_code: p.currency,
            base_minor: Paise::ZERO,
            overage_minor: Paise::ZERO,
            receivable_collected_minor: Paise::ZERO,
            discount_minor: Paise::ZERO,
            proration_credit_applied_minor: Paise::ZERO,
            late_fee_minor: Paise::ZERO,
            taxable_minor: Paise::ZERO,
            cgst_minor: Paise::ZERO,
            sgst_minor: Paise::ZERO,
            igst_minor: Paise::ZERO,
            round_off_minor: 0,
            total_due_minor: Paise::ZERO,
            amount_paid_minor: Paise::ZERO,
            credit_generated_minor: Paise::ZERO,
            payment_collection_id: None,
            provider_payment_ref: None,
            attempt_count: 0,
            next_retry_at_ms: None,
            last_error_code: None,
            paid_at_ms: Some(p.now_ms),
            version: 1,
            created_at_ms: p.now_ms,
            updated_at_ms: p.now_ms,
        };
        stmts.push(PlatformCycleRepository::insert_cycle_stmt(&tr_cycle));
        return Ok(InitialArtifacts {
            sub_state: PlatformSubscriptionState::Trial,
            cycle: Some(tr_cycle),
            invoice: None,
            plain_secret: None,
            secret_hmac: None,
            secret_exp: None,
            stmts,
        });
    }

    let net_taxable_arg = Paise(p.gross_cycle_base.0.saturating_sub(p.discount_minor.0));
    let bill = compute_gst_invoice_bill(
        p.currency,
        &p.plan.display_name,
        &p.plan.sac_code,
        net_taxable_arg,
        p.plan.gst_rate_bps,
        p.plan.tax_inclusive,
        p.gst_treatment,
        &p.ctrl.seller_state_code,
        p.buyer_country,
        p.buyer_state,
        active_lut_tuple(p.ctrl),
        p.ctrl.usd_inr_effective_rate_bps,
        p.now_ms,
    )?;
    let inv_prefix = if bill.total_minor == Paise::ZERO { "BOS" } else { "BIL" };
    let inv_num = PlatformCycleRepository::allocate_next_doc_number(
        p.store,
        p.ctrl.seller_gstin.as_deref(),
        inv_prefix,
        p.now_ms,
        p.now_ms,
    )
    .await?;

    let is_free = bill.total_minor == Paise::ZERO;
    let is_b2b = !is_free && p.b2b_terms > 0;
    let due_at = if is_b2b {
        p.now_ms
            .checked_add(i64::from(p.b2b_terms) * DAY_MS)
            .ok_or(EngineError::MathOverflow)?
    } else {
        p.now_ms
    };
    let cycle_id = PlatformCycleId::new();
    let cyc = PlatformCycleDto {
        id: cycle_id.clone(),
        shop_id: p.shop_id.clone(),
        subscription_id: p.sub_id.clone(),
        cycle_number: 1,
        cycle_kind: PlatformCycleKind::Initial,
        idempotency_key: p.idempotency_key.to_string(),
        status: if is_free { PlatformCycleStatus::Paid } else { PlatformCycleStatus::PaymentPending },
        period_start_ms: p.period_start,
        period_end_ms: p.period_end,
        due_at_ms: due_at,
        pre_debit_notified_at_ms: None,
        charge_mode: if is_free {
            PlatformChargeMode::FreeZero
        } else if is_b2b {
            PlatformChargeMode::B2bNetTerms
        } else {
            PlatformChargeMode::CitCheckout
        },
        fallback_cit_reason: None,
        currency_code: p.currency,
        base_minor: p.gross_cycle_base,
        overage_minor: Paise::ZERO,
        receivable_collected_minor: Paise::ZERO,
        discount_minor: p.discount_minor,
        proration_credit_applied_minor: Paise::ZERO,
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
        paid_at_ms: if is_free { Some(p.now_ms) } else { None },
        version: 1,
        created_at_ms: p.now_ms,
        updated_at_ms: p.now_ms,
    };
    let inv = PlatformInvoiceDto {
        id: PlatformInvoiceId::new(),
        shop_id: p.shop_id.clone(),
        subscription_id: Some(p.sub_id.clone()),
        cycle_id: Some(cycle_id),
        wallet_entry_id: None,
        invoice_number: inv_num,
        doc_kind: bill.doc_kind,
        sac_code: p.plan.sac_code.clone(),
        gst_treatment: p.gst_treatment,
        supply_type: bill.supply_type,
        currency_code: p.currency,
        inr_equiv_total_paise: bill.inr_equiv_total_paise,
        fx_rate_bps: bill.fx_rate_bps,
        seller_state_code: p.ctrl.seller_state_code.clone(),
        seller_gstin: p.ctrl.seller_gstin.clone(),
        buyer_state_code: p.buyer_state.to_string(),
        buyer_country_code: p.buyer_country.to_string(),
        buyer_gstin: p.buyer_gstin.map(ToString::to_string),
        lines: bill.lines,
        taxable_minor: bill.taxable_minor,
        cgst_minor: bill.cgst_minor,
        sgst_minor: bill.sgst_minor,
        igst_minor: bill.igst_minor,
        round_off_minor: bill.round_off_minor,
        late_fee_minor: Paise::ZERO,
        total_minor: bill.total_minor,
        outstanding_minor: if is_free { Paise::ZERO } else { bill.total_minor },
        credited_minor: Paise::ZERO,
        status: if is_free { "PAID".to_string() } else { "ISSUED".to_string() },
        issued_at_ms: p.now_ms,
        due_at_ms: due_at,
        paid_at_ms: if is_free { Some(p.now_ms) } else { None },
        version: 1,
        created_at_ms: p.now_ms,
        updated_at_ms: p.now_ms,
    };
    stmts.push(PlatformCycleRepository::insert_cycle_stmt(&cyc));
    stmts.push(PlatformCycleRepository::insert_invoice_stmt(&inv)?);

    let (sub_state, plain_secret, secret_hmac, secret_exp) = if is_free || is_b2b {
        (PlatformSubscriptionState::Active, None, None, None)
    } else {
        let cs = format!("pb_cs_{}", UlidId::new());
        let cs_hmac = compute_hmac_sha256_hex(
            p.keys.hmac_index_key.expose_secret().as_bytes(),
            format!("pb_cs:{}:{}:{cs}", p.shop_id, p.sub_id).as_bytes(),
        )?;
        (
            PlatformSubscriptionState::Incomplete,
            Some(cs),
            Some(cs_hmac),
            Some(p.now_ms.saturating_add(PORTAL_SECRET_TTL_MS)),
        )
    };

    Ok(InitialArtifacts {
        sub_state,
        cycle: Some(cyc),
        invoice: Some(inv),
        plain_secret,
        secret_hmac,
        secret_exp,
        stmts,
    })
}
