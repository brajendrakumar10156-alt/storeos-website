//! Prepaid Usage & AI Credit Wallet (`topup_usage_wallet` taxed ONCE at top-up under SAC `998314`).

use crate::engine_tax_invoice::compute_gst_invoice_bill;
use crate::inputs::TopupUsageWalletInput;
use crate::models::PlatformGstTreatment;
use crate::models_ops::{PlatformInvoiceDto, PlatformUsageWalletDto, PlatformWalletEntryDto};
use crate::repository::PlatformBillingRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::repository_wallets::PlatformWalletRepository;
use crate::service_helpers::{
    active_lut_tuple, commit_pb_named_mutation, guard_tenant_self_serve, make_audit_event,
};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, Paise, PlatformInvoiceId, PlatformUsageWalletId, RequestContext, ShopId, UlidId,
};

pub async fn get_wallet(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    shop_id: &ShopId,
) -> Result<Option<PlatformUsageWalletDto>, EngineError> {
    guard_tenant_self_serve(ctx, shop_id, "platform_wallet", "read")?;
    PlatformWalletRepository::get_wallet_by_shop(store, shop_id).await
}

pub async fn topup_usage_wallet(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: TopupUsageWalletInput,
    now_ms: i64,
) -> Result<(PlatformUsageWalletDto, PlatformInvoiceDto), EngineError> {
    guard_tenant_self_serve(ctx, &input.shop_id, "platform_wallet", "create")?;
    input.amount_minor.validate_d1_safe()?;
    if input.amount_minor.0 <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_TOPUP_AMOUNT",
            message: "Wallet top-up amount must be positive".to_string(),
        });
    }
    if input.idempotency_key.trim().is_empty() {
        return Err(EngineError::Validation {
            code: "MISSING_IDEMPOTENCY_KEY",
            message: "idempotency_key is required for wallet top-up".to_string(),
        });
    }

    if let Some(existing_entry) =
        PlatformWalletRepository::find_wallet_entry_by_idem(store, &input.shop_id, &input.idempotency_key)
            .await?
        && let Some(wallet) = PlatformWalletRepository::get_wallet_by_shop(store, &input.shop_id).await?
        && let Some(inv) =
            PlatformCycleRepository::find_invoice_by_wallet_entry(store, &input.shop_id, &existing_entry.id)
                .await?
    {
        return Ok((wallet, inv));
    }

    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;
    let sub_opt = PlatformSubscriptionRepository::find_subscription_by_shop(store, &input.shop_id).await?;
    let (gst_treatment, buyer_country, buyer_state, buyer_gstin, default_tax_inc, sac_code, gst_bps, sub_id) =
        match sub_opt {
            Some(ref s) => (
                s.gst_treatment,
                s.buyer_country_code.as_str(),
                s.buyer_state_code.as_str(),
                s.buyer_gstin.as_deref(),
                s.tax_inclusive,
                s.plan_snapshot.sac_code.as_str(),
                s.plan_snapshot.gst_rate_bps,
                Some(s.id.clone()),
            ),
            None => (
                PlatformGstTreatment::Unregistered,
                "IN",
                ctrl.seller_state_code.as_str(),
                None,
                true,
                ctrl.default_sac_code.as_str(),
                ctrl.default_gst_rate_bps,
                None,
            ),
        };

    let tax_inclusive = input.tax_inclusive.unwrap_or(default_tax_inc);
    let bill = compute_gst_invoice_bill(
        input.currency_code,
        "Prepaid Platform Usage & AI Credits Top-Up",
        sac_code,
        input.amount_minor,
        gst_bps,
        tax_inclusive,
        gst_treatment,
        &ctrl.seller_state_code,
        buyer_country,
        buyer_state,
        active_lut_tuple(&ctrl),
        ctrl.usd_inr_effective_rate_bps,
        now_ms,
    )?;

    let existing_wallet = PlatformWalletRepository::get_wallet_by_shop(store, &input.shop_id).await?;
    let mut wallet = match existing_wallet {
        Some(mut w) => {
            if w.currency_code != input.currency_code {
                return Err(EngineError::Validation {
                    code: "WALLET_CURRENCY_MISMATCH",
                    message: format!("Wallet currency is {}, cannot top up {}", w.currency_code.as_str(), input.currency_code.as_str()),
                });
            }
            w.balance_minor = Paise(
                w.balance_minor
                    .0
                    .checked_add(bill.taxable_minor.0)
                    .ok_or(EngineError::MathOverflow)?,
            );
            w.updated_at_ms = now_ms;
            w
        }
        None => PlatformUsageWalletDto {
            id: PlatformUsageWalletId::new(),
            shop_id: input.shop_id.clone(),
            currency_code: input.currency_code,
            balance_minor: bill.taxable_minor,
            reserved_minor: Paise::ZERO,
            current_period_overage_minor: Paise::ZERO,
            low_balance_threshold_minor: Paise::ZERO,
            version: 0,
            updated_at_ms: now_ms,
        },
    };

    let entry_id = format!("we_{}", UlidId::new());
    let entry = PlatformWalletEntryDto {
        id: entry_id.clone(),
        shop_id: input.shop_id.clone(),
        wallet_id: wallet.id.clone(),
        entry_kind: "TOPUP".to_string(),
        idempotency_key: input.idempotency_key.clone(),
        resource_key: None,
        units_delta: 0,
        amount_minor: bill.taxable_minor.0,
        balance_after_minor: wallet.balance_minor,
        reference_id: input.payment_ref.clone(),
        note: input.note,
        created_at_ms: now_ms,
    };

    let inv_num = PlatformCycleRepository::allocate_next_doc_number(
        store,
        ctrl.seller_gstin.as_deref(),
        if bill.total_minor == Paise::ZERO { "BOS" } else { "BIL" },
        now_ms,
        now_ms,
    )
    .await?;
    let invoice = PlatformInvoiceDto {
        id: PlatformInvoiceId::new(),
        shop_id: input.shop_id.clone(),
        subscription_id: sub_id,
        cycle_id: None,
        wallet_entry_id: Some(entry_id),
        invoice_number: inv_num,
        doc_kind: bill.doc_kind,
        sac_code: sac_code.to_string(),
        gst_treatment,
        supply_type: bill.supply_type,
        currency_code: input.currency_code,
        inr_equiv_total_paise: bill.inr_equiv_total_paise,
        fx_rate_bps: bill.fx_rate_bps,
        seller_state_code: ctrl.seller_state_code.clone(),
        seller_gstin: ctrl.seller_gstin.clone(),
        buyer_state_code: buyer_state.to_string(),
        buyer_country_code: buyer_country.to_string(),
        buyer_gstin: buyer_gstin.map(ToString::to_string),
        lines: bill.lines,
        taxable_minor: bill.taxable_minor,
        cgst_minor: bill.cgst_minor,
        sgst_minor: bill.sgst_minor,
        igst_minor: bill.igst_minor,
        round_off_minor: bill.round_off_minor,
        late_fee_minor: Paise::ZERO,
        total_minor: bill.total_minor,
        outstanding_minor: Paise::ZERO,
        credited_minor: Paise::ZERO,
        status: "PAID".to_string(),
        issued_at_ms: now_ms,
        due_at_ms: now_ms,
        paid_at_ms: Some(now_ms),
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let mut stmts = Vec::with_capacity(4);
    if wallet.version == 0 {
        wallet.version = 1;
        stmts.push(PlatformWalletRepository::insert_wallet_stmt(&wallet));
    } else {
        let expected_v = wallet.version;
        stmts.push(PlatformWalletRepository::update_wallet_balances_stmt(&wallet, expected_v));
    }
    stmts.push(PlatformWalletRepository::insert_wallet_entry_stmt(&entry));
    stmts.push(PlatformCycleRepository::insert_invoice_stmt(&invoice)?);

    let audit = make_audit_event(
        ctx,
        &input.shop_id,
        "platform_wallet.topup",
        format!("Credited {} net to prepaid usage wallet (GST invoice {})", bill.taxable_minor.0, invoice.invoice_number),
        json!({ "wallet_id": wallet.id, "invoice_id": invoice.id, "net_credited_minor": bill.taxable_minor.0 }),
        now_ms,
    );
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        stmts,
        Some(audit),
        ("platform_billing.wallet_topped_up", json!({ "shop_id": input.shop_id, "invoice_id": invoice.id })),
        now_ms,
    )
    .await?;

    let saved_w = PlatformWalletRepository::get_wallet_by_shop(store, &input.shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_usage_wallet".to_string(),
            id: input.shop_id.to_string(),
        })?;
    Ok((saved_w, invoice))
}
