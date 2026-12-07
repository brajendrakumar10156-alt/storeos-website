//! TDS/TCS Withholding (`194Q`, `194O`, `206C1H`, IT Act 2025 `393`), LDC OCC accounting,
//! IRN freeze guards & proportional Credit-Note Reversal (`storeos-tax`).

use crate::decoders_gst::decode_credit_note_row;
use crate::engine_calc::{add_i64, mul_ppm_half_up};
use crate::models_gst::{IrnStatus, NoteKind};
use crate::models_gst_inputs::{
    TaxWithholdingEntryDto, WithholdingBaseKind, WithholdingRuleConfig, WithholdingStatus,
};
use crate::repository_gst::GstRepository;
use crate::validators::{
    mask_tax_identifier, validate_fiscal_year, validate_pan_number, validate_rate_ppm,
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    EngineError, GstCreditNoteId, GstInvoiceId, LowerDeductionCertId, RequestContext, SecretString,
    TaxWithholdingEntryId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, is_storefront_actor, require_non_empty, OutboxMutation,
};

#[allow(clippy::too_many_arguments)]
pub(crate) async fn evaluate_and_record_withholding_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_key: &SecretString,
    financial_year: &str,
    invoice_id: &GstInvoiceId,
    pan_raw: Option<&str>,
    rule: &WithholdingRuleConfig,
    now_ms: i64,
) -> Result<TaxWithholdingEntryDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "gst_invoice".into(), operation: "withholding".into() });
    }
    guard_write(ctx, &ctx.shop_id, "gst_invoice", "update")?;
    let fy = validate_fiscal_year(financial_year)?;
    let sec = require_non_empty(&rule.section_code, "INVALID_WHLD_SECTION", "section_code", 24)?.to_ascii_uppercase();
    validate_rate_ppm(rule.rate_ppm)?;
    validate_rate_ppm(rule.no_pan_rate_ppm)?;

    let cfg = GstRepository::find_tax_config(store, &ctx.shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "TaxConfig".to_string(),
            id: ctx.shop_id.to_string(),
        })?;
    if !cfg.enable_tcs_tds {
        return Err(EngineError::InvalidStateTransition {
            entity: "tax_config",
            from: "TCS_TDS_DISABLED".into(),
            to: "WITHHOLDING".into(),
        });
    }

    let inv = GstRepository::find_invoice_by_id(store, &ctx.shop_id, invoice_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "GstInvoice".into(), id: invoice_id.to_string() })?;
    if inv.status != "ISSUED" {
        return Err(EngineError::InvalidStateTransition { entity: "gst_invoice", from: inv.status, to: "WITHHOLDING".into() });
    }
    if rule.add_to_invoice_total && inv.irn_status == IrnStatus::Generated {
        return Err(EngineError::InvalidStateTransition {
            entity: "gst_invoice",
            from: "IRN_GENERATED".into(),
            to: "TCS_ADD_TO_TOTAL".into(),
        });
    }

    let (pan_hmac, pan_masked, has_pan) = match pan_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let pan = validate_pan_number(raw)?;
            let h = compute_hmac_sha256_hex(master_key.expose_secret().as_bytes(), format!("{}|{pan}", ctx.shop_id).as_bytes())?;
            (h, mask_tax_identifier(&pan), true)
        }
        None => (
            compute_hmac_sha256_hex(master_key.expose_secret().as_bytes(), format!("{}|NO_PAN", ctx.shop_id).as_bytes())?,
            "NO_PAN".to_string(),
            false,
        ),
    };

    let base_kind = if rule.base_includes_gst { WithholdingBaseKind::GrossTotal } else { WithholdingBaseKind::NetTotal };
    let base_minor = if rule.base_includes_gst { inv.total_minor } else { inv.taxable_minor };

    let prev_cum = GstRepository::sum_fy_withholding_base(store, &ctx.shop_id, &fy, &pan_hmac, &sec).await?;
    let new_cum = add_i64(prev_cum, base_minor)?;
    let chargeable = if new_cum <= rule.threshold_minor {
        0
    } else if rule.only_on_excess {
        new_cum.saturating_sub(prev_cum.max(rule.threshold_minor)).min(base_minor)
    } else {
        base_minor
    };

    let mut stmts = Vec::new();
    let mut ldc_id: Option<LowerDeductionCertId> = None;
    let std_rate = if has_pan { rule.rate_ppm } else { rule.no_pan_rate_ppm };
    let withheld_minor = if chargeable == 0 {
        0
    } else if has_pan
        && let Some(ldc) = GstRepository::find_ldc_by_pan_hmac(store, &ctx.shop_id, &pan_hmac, &sec, now_ms).await?
    {
        let rem_cap = ldc.limit_minor.saturating_sub(ldc.utilized_minor);
        let under_ldc = chargeable.min(rem_cap);
        let over_cap = chargeable.saturating_sub(under_ldc);
        let tax_ldc = mul_ppm_half_up(under_ldc, ldc.reduced_rate_ppm)?;
        let tax_std = mul_ppm_half_up(over_cap, std_rate)?;
        if under_ldc > 0 {
            ldc_id = Some(ldc.id.clone());
            stmts.push(SqlStmt::new(
                "UPDATE lower_deduction_certs SET utilized_minor = utilized_minor + ? WHERE shop_id = ? AND id = ? AND utilized_minor = ?",
                vec![under_ldc.into(), (&ctx.shop_id).into(), (&ldc.id).into(), ldc.utilized_minor.into()],
            ));
            stmts.push(SqlStmt::new(
                "INSERT INTO lower_deduction_certs (
                    id, shop_id, pan_number_sealed, pan_number_hmac, pan_number_masked, section_code,
                    certificate_no, reduced_rate_ppm, limit_minor, utilized_minor, valid_from_ms, valid_to_ms
                 ) SELECT
                    id, shop_id, pan_number_sealed, pan_number_hmac, pan_number_masked, section_code,
                    certificate_no, reduced_rate_ppm, limit_minor, utilized_minor, valid_from_ms, valid_to_ms
                 FROM lower_deduction_certs WHERE shop_id = ? AND id = ? AND changes() = 0",
                vec![(&ctx.shop_id).into(), (&ldc.id).into()],
            ));
        }
        add_i64(tax_ldc, tax_std)?
    } else {
        mul_ppm_half_up(chargeable, std_rate)?
    };

    let entry_id = TaxWithholdingEntryId::new();
    stmts.push(SqlStmt::new(
        "INSERT INTO tax_withholding_entries (
            id, shop_id, financial_year, gst_invoice_id, credit_note_id, pan_number_hmac,
            pan_number_masked, section_code, base_kind, taxable_base_minor, withheld_minor,
            status, ldc_id, created_at_ms
         ) VALUES (?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, 'SETTLED', ?, ?)",
        vec![
            (&entry_id).into(), (&ctx.shop_id).into(), fy.clone().into(), (&inv.id).into(),
            pan_hmac.into(), pan_masked.clone().into(), sec.clone().into(),
            base_kind.as_str().into(), base_minor.into(), withheld_minor.into(),
            ldc_id.as_ref().map_or(SqlValue::Null, Into::into), now_ms.into(),
        ],
    ));

    if withheld_minor > 0 {
        if rule.add_to_invoice_total {
            stmts.push(SqlStmt::new(
                "UPDATE gst_invoices SET tcs_minor = tcs_minor + ?, total_minor = total_minor + ? WHERE shop_id = ? AND id = ?",
                vec![withheld_minor.into(), withheld_minor.into(), (&ctx.shop_id).into(), (&inv.id).into()],
            ));
        } else {
            stmts.push(SqlStmt::new(
                "UPDATE gst_invoices SET tds_minor = tds_minor + ? WHERE shop_id = ? AND id = ?",
                vec![withheld_minor.into(), (&ctx.shop_id).into(), (&inv.id).into()],
            ));
        }
    }

    let mutation = OutboxMutation::named(
        "tax.withholding.recorded",
        json!({ "shop_id": ctx.shop_id, "id": entry_id, "section": sec, "withheld_minor": withheld_minor }),
    );
    let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    if ldc_id.is_some() && res.first().is_some_and(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "LowerDeductionCert utilized_minor modified concurrently".to_string(),
        });
    }

    Ok(TaxWithholdingEntryDto {
        id: entry_id, shop_id: ctx.shop_id.clone(), financial_year: fy,
        gst_invoice_id: Some(inv.id), credit_note_id: None, pan_number_masked: pan_masked,
        section_code: sec, base_kind, taxable_base_minor: base_minor, withheld_minor,
        status: WithholdingStatus::Settled, ldc_id, created_at_ms: now_ms,
    })
}

pub(crate) async fn reverse_withholding_on_credit_note_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    credit_note_id: &GstCreditNoteId,
    now_ms: i64,
) -> Result<Vec<TaxWithholdingEntryDto>, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "gst_credit_note".into(), operation: "reverse_withholding".into() });
    }
    guard_write(ctx, &ctx.shop_id, "gst_credit_note", "update")?;
    let cn_row = store
        .query_one_opt(
            "SELECT * FROM gst_credit_notes WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), credit_note_id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "GstCreditNote".into(), id: credit_note_id.to_string() })?;
    let cn = decode_credit_note_row(&cn_row)?;
    if cn.note_kind != NoteKind::CreditNote {
        return Err(EngineError::InvalidStateTransition {
            entity: "gst_credit_note",
            from: "DEBIT_NOTE".into(),
            to: "REVERSE_WITHHOLDING".into(),
        });
    }
    let already_rev = store
        .query_one_opt(
            "SELECT id FROM tax_withholding_entries WHERE shop_id = ? AND credit_note_id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&cn.id).into()],
        )
        .await?;
    if already_rev.is_some() {
        return Err(EngineError::InvalidStateTransition {
            entity: "gst_credit_note",
            from: "WITHHOLDING_ALREADY_REVERSED".into(),
            to: "REVERSE_WITHHOLDING".into(),
        });
    }
    let orig = GstRepository::find_invoice_by_id(store, &ctx.shop_id, &cn.original_invoice_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "GstInvoice".into(), id: cn.original_invoice_id.to_string() })?;

    let rows = store
        .query_all(
            "SELECT * FROM tax_withholding_entries WHERE shop_id = ? AND gst_invoice_id = ? AND status != 'REVERSED'",
            vec![(&ctx.shop_id).into(), (&orig.id).into()],
        )
        .await?;

    let mut stmts = Vec::new();
    let mut out = Vec::with_capacity(rows.rows.len());
    let denom = Decimal::from(orig.total_minor.max(1));
    let numer = Decimal::from(cn.total_minor);

    for r in &rows.rows {
        let fy = storeos_mod_common::row_str(r, "financial_year")?;
        let hmac = storeos_mod_common::row_str(r, "pan_number_hmac")?;
        let masked = storeos_mod_common::row_str(r, "pan_number_masked")?;
        let sec = storeos_mod_common::row_str(r, "section_code")?;
        let base_s = storeos_mod_common::row_str(r, "base_kind")?;
        let base_kind = if base_s == "GROSS_TOTAL" { WithholdingBaseKind::GrossTotal } else { WithholdingBaseKind::NetTotal };
        let orig_base = storeos_mod_common::row_i64(r, "taxable_base_minor")?;
        let orig_wh = storeos_mod_common::row_i64(r, "withheld_minor")?;
        let entry_ldc_id = r
            .get("ldc_id")
            .and_then(serde_json::Value::as_str)
            .map(LowerDeductionCertId::parse)
            .transpose()?;

        let rev_base = scale_neg(orig_base, numer, denom)?;
        let rev_wh = scale_neg(orig_wh, numer, denom)?;
        if let Some(ref lid) = entry_ldc_id
            && let Some(ldc_row) = store
                .query_one_opt(
                    "SELECT utilized_minor FROM lower_deduction_certs WHERE shop_id = ? AND id = ? LIMIT 1",
                    vec![(&ctx.shop_id).into(), lid.into()],
                )
                .await?
        {
            let cur_util = storeos_mod_common::row_i64(&ldc_row, "utilized_minor")?;
            let restore = (-rev_base).max(0).min(orig_base).min(cur_util);
            if restore > 0 {
                stmts.push(SqlStmt::new(
                    "UPDATE lower_deduction_certs SET utilized_minor = MAX(0, utilized_minor - ?) WHERE shop_id = ? AND id = ? AND utilized_minor = ?",
                    vec![restore.into(), (&ctx.shop_id).into(), lid.into(), cur_util.into()],
                ));
            }
        }
        let rev_id = TaxWithholdingEntryId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO tax_withholding_entries (
                id, shop_id, financial_year, gst_invoice_id, credit_note_id, pan_number_hmac,
                pan_number_masked, section_code, base_kind, taxable_base_minor, withheld_minor,
                status, ldc_id, created_at_ms
             ) VALUES (?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, 'REVERSED', ?, ?)",
            vec![
                (&rev_id).into(), (&ctx.shop_id).into(), fy.clone().into(), (&cn.id).into(),
                hmac.into(), masked.clone().into(), sec.clone().into(), base_s.into(),
                rev_base.into(), rev_wh.into(),
                entry_ldc_id.as_ref().map_or(SqlValue::Null, Into::into), now_ms.into(),
            ],
        ));
        out.push(TaxWithholdingEntryDto {
            id: rev_id, shop_id: ctx.shop_id.clone(), financial_year: fy,
            gst_invoice_id: None, credit_note_id: Some(cn.id.clone()), pan_number_masked: masked,
            section_code: sec, base_kind, taxable_base_minor: rev_base, withheld_minor: rev_wh,
            status: WithholdingStatus::Reversed, ldc_id: entry_ldc_id, created_at_ms: now_ms,
        });
    }

    if !stmts.is_empty() {
        let mutation = OutboxMutation::named("tax.withholding.reversed", json!({ "shop_id": ctx.shop_id, "credit_note_id": cn.id, "count": out.len() }));
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    }
    Ok(out)
}

fn scale_neg(orig_val: i64, numer: Decimal, denom: Decimal) -> Result<i64, EngineError> {
    let q = Decimal::from(orig_val)
        .checked_mul(numer)
        .ok_or(EngineError::MathOverflow)?
        .checked_div(denom)
        .ok_or(EngineError::MathOverflow)?;
    let r = q.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let abs = i64::try_from(r.mantissa()).map_err(|_| EngineError::MathOverflow)?;
    Ok(-abs)
}
