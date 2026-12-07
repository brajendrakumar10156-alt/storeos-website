//! Unpaid-First GST Credit Notes (`issue_credit_note`) reducing unpaid invoice & open cycle
//! liabilities FIRST before crediting any excess onto `credit_balance_minor`.

use crate::engine_tax_invoice::{compute_gst_invoice_bill, net_credit_note_lines_irp};
use crate::inputs::IssueCreditNoteInput;
use crate::models::{PlatformCycleStatus, PlatformGstTreatment};
use crate::models_ops::{PlatformCreditNoteDto, PlatformInvoiceLineSnapshot};
use crate::repository::PlatformBillingRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{commit_pb_statements, guard_operator_write, make_audit_event};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{EngineError, Paise, PlatformCreditNoteId, RequestContext};
use storeos_mod_common::require_non_empty;

pub async fn issue_credit_note(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: IssueCreditNoteInput,
    now_ms: i64,
) -> Result<PlatformCreditNoteDto, EngineError> {
    guard_operator_write(ctx, "platform_credit_note", "create")?;
    input.taxable_credit_minor.validate_d1_safe()?;
    if input.taxable_credit_minor.0 <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_CREDIT_AMOUNT",
            message: "taxable_credit_minor must be positive".to_string(),
        });
    }
    let clean_reason = require_non_empty(&input.reason, "INVALID_CREDIT_REASON", "Reason", 240)?;

    let mut inv =
        PlatformCycleRepository::find_invoice_by_id(store, &input.shop_id, &input.original_invoice_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "platform_invoice".to_string(),
                id: input.original_invoice_id.to_string(),
            })?;
    let prior_cns = PlatformCycleRepository::list_credit_notes_for_invoice(
        store,
        &input.shop_id,
        &inv.id,
    )
    .await?;
    let already_credited_taxable: i64 = prior_cns.iter().map(|c| c.taxable_minor.0).sum();
    let max_remaining_taxable = inv.taxable_minor.0.saturating_sub(already_credited_taxable);
    if input.taxable_credit_minor.0 > max_remaining_taxable {
        return Err(EngineError::Validation {
            code: "CREDIT_EXCEEDS_INVOICE_REMAINING",
            message: format!(
                "Credit {} exceeds remaining creditable invoice taxable amount {max_remaining_taxable}",
                input.taxable_credit_minor.0
            ),
        });
    }

    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;
    let eff_gst_bps = inv.lines.first().map_or(0, |l| l.gst_rate_bps);
    let calc_treatment = if eff_gst_bps == 0
        && matches!(
            inv.gst_treatment,
            PlatformGstTreatment::SezWop | PlatformGstTreatment::OverseasExport
        ) {
        PlatformGstTreatment::Regular
    } else {
        inv.gst_treatment
    };
    let cn_bill = compute_gst_invoice_bill(
        inv.currency_code,
        &clean_reason,
        &inv.sac_code,
        input.taxable_credit_minor,
        eff_gst_bps,
        false,
        calc_treatment,
        &inv.seller_state_code,
        &inv.buyer_country_code,
        &inv.buyer_state_code,
        None,
        ctrl.usd_inr_effective_rate_bps,
        now_ms,
    )?;

    let mut raw_lines = inv.lines.clone();
    raw_lines.push(PlatformInvoiceLineSnapshot {
        line_no: raw_lines.len() + 1,
        description: clean_reason.clone(),
        sac_code: inv.sac_code.clone(),
        qty: 1,
        unit_minor: -cn_bill.taxable_minor.0,
        discount_minor: 0,
        taxable_minor: -cn_bill.taxable_minor.0,
        gst_rate_bps: eff_gst_bps,
        cgst_minor: -cn_bill.cgst_minor.0,
        sgst_minor: -cn_bill.sgst_minor.0,
        igst_minor: -cn_bill.igst_minor.0,
        line_total_minor: -cn_bill.total_minor.0,
    });
    let netted_lines = net_credit_note_lines_irp(&raw_lines)?;

    let cn_num = PlatformCycleRepository::allocate_next_doc_number(
        store,
        ctrl.seller_gstin.as_deref(),
        "CN",
        now_ms,
        now_ms,
    )
    .await?;
    let refund_mode = input
        .refund_mode
        .unwrap_or_else(|| "CREDIT_BALANCE".to_string())
        .to_ascii_uppercase();

    let cn = PlatformCreditNoteDto {
        id: PlatformCreditNoteId::new(),
        shop_id: input.shop_id.clone(),
        original_invoice_id: inv.id.clone(),
        credit_note_number: cn_num,
        adjustment_kind: input.adjustment_kind.to_ascii_uppercase(),
        reason: clean_reason,
        refund_mode: refund_mode.clone(),
        provider_refund_ref: input.provider_refund_ref,
        taxable_minor: cn_bill.taxable_minor,
        cgst_minor: cn_bill.cgst_minor,
        sgst_minor: cn_bill.sgst_minor,
        igst_minor: cn_bill.igst_minor,
        round_off_minor: cn_bill.round_off_minor,
        total_minor: cn_bill.total_minor,
        netted_lines,
        issued_at_ms: now_ms,
        version: 1,
    };

    // Unpaid-first settlement: reduce invoice outstanding + open cycle due BEFORE excess credit_balance!
    let inv_ver = inv.version;
    let applied_to_unpaid = cn.total_minor.0.min(inv.outstanding_minor.0);
    inv.outstanding_minor = Paise(inv.outstanding_minor.0.saturating_sub(applied_to_unpaid));
    inv.credited_minor = Paise(
        inv.credited_minor
            .0
            .checked_add(cn.total_minor.0)
            .ok_or(EngineError::MathOverflow)?,
    );
    if inv.outstanding_minor == Paise::ZERO {
        inv.status = if inv.credited_minor >= inv.total_minor {
            "CREDITED".to_string()
        } else {
            "PAID".to_string()
        };
        inv.paid_at_ms = inv.paid_at_ms.or(Some(now_ms));
    }
    inv.updated_at_ms = now_ms;

    let mut stmts = vec![
        PlatformCycleRepository::insert_credit_note_stmt(&cn)?,
        PlatformCycleRepository::update_invoice_settlement_stmt(&inv, inv_ver),
    ];

    if applied_to_unpaid > 0
        && let Some(ref cid) = inv.cycle_id
        && let Some(mut cyc) = PlatformCycleRepository::find_cycle_by_id(store, &input.shop_id, cid).await?
        && !matches!(
            cyc.status,
            PlatformCycleStatus::Paid | PlatformCycleStatus::Credited | PlatformCycleStatus::Voided
        )
    {
        let cv = cyc.version;
        let rem_due = cyc.total_due_minor.0.saturating_sub(cyc.amount_paid_minor.0);
        let reduce = applied_to_unpaid.min(rem_due);
        cyc.credit_generated_minor = Paise(cyc.credit_generated_minor.0.saturating_add(reduce));
        cyc.amount_paid_minor = Paise(cyc.amount_paid_minor.0.saturating_add(reduce));
        if cyc.amount_paid_minor >= cyc.total_due_minor {
            cyc.status = PlatformCycleStatus::Credited;
            cyc.paid_at_ms = cyc.paid_at_ms.or(Some(now_ms));
        }
        cyc.updated_at_ms = now_ms;
        stmts.push(PlatformCycleRepository::update_cycle_stmt(&cyc, cv));
    }

    let excess_for_wallet = cn.total_minor.0.saturating_sub(applied_to_unpaid);
    if excess_for_wallet > 0
        && refund_mode == "CREDIT_BALANCE"
        && let Some(mut sub) =
            PlatformSubscriptionRepository::find_subscription_by_shop(store, &input.shop_id).await?
    {
        let sv = sub.version;
        sub.credit_balance_minor = Paise(
            sub.credit_balance_minor
                .0
                .checked_add(excess_for_wallet)
                .ok_or(EngineError::MathOverflow)?,
        );
        sub.updated_at_ms = now_ms;
        stmts.push(PlatformSubscriptionRepository::update_subscription_stmt(&sub, sv)?);
    }

    let audit = make_audit_event(
        ctx,
        &input.shop_id,
        "platform_credit_note.issued",
        format!(
            "Issued Credit Note {} ({} minor; {} applied to unpaid balance, {} credited)",
            cn.credit_note_number, cn.total_minor.0, applied_to_unpaid, excess_for_wallet
        ),
        json!({ "credit_note_id": cn.id, "invoice_id": inv.id }),
        now_ms,
    );
    commit_pb_statements(
        store,
        sink,
        ctx,
        stmts,
        Some(audit),
        PlatformBillingEvent::CreditNoteIssued {
            credit_note_id: cn.id.clone(),
            invoice_id: inv.id,
            total_minor: cn.total_minor,
        },
        now_ms,
    )
    .await?;

    Ok(cn)
}
