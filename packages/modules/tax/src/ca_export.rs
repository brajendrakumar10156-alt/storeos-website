//! GSTR-1 Portal JSON, Signed GSTR-3B Net Summary (safe on credit-note-heavy months)
//! & SHA-256 Audited CA Monthly Export Persistence (`ca_export_batches`) (`storeos-tax`).

use crate::ca_workbook::{
    build_ca_xlsx_workbook, build_formula_safe_csv, build_tally_safe_xml, merge_monthly_hsn_summary,
};
use crate::engine_calc::add_i64;
use crate::models_gst::{GstInvoiceDto, GstrSection, NoteKind};
use crate::models_gst_inputs::{CaMonthlyPackDto, Gstr3bSummaryDto};
use crate::repository_gst::GstRepository;
use crate::validators::validate_yyyymm;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CaExportBatchId, EngineError, RequestContext};
use storeos_mod_common::{commit_with_outbox, guard_read, is_storefront_actor, OutboxMutation};

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as u64;
    let m_adj = (if m > 2 { m - 3 } else { m + 9 }) as u64;
    let doy = (153 * m_adj + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Computes exact `[from_ms, to_ms_excl)` IST (`UTC+05:30`) epoch boundaries for `YYYYMM`.
pub fn ist_month_range_ms(period_yyyymm: &str) -> Result<(i64, i64), EngineError> {
    let clean = validate_yyyymm(period_yyyymm)?;
    let year: i64 = clean.get(..4).and_then(|s| s.parse().ok()).ok_or(EngineError::MathOverflow)?;
    let month: i64 = clean.get(4..6).and_then(|s| s.parse().ok()).ok_or(EngineError::MathOverflow)?;
    let (next_y, next_m) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let start_secs = days_from_civil(year, month, 1) * 86_400 - 19_800;
    let end_secs = days_from_civil(next_y, next_m, 1) * 86_400 - 19_800;
    Ok((start_secs * 1000, end_secs * 1000))
}

pub async fn build_and_persist_ca_monthly_pack(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    period_yyyymm: &str,
    now_ms: i64,
) -> Result<CaMonthlyPackDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "gst_report".into(), operation: "export".into() });
    }
    guard_read(ctx, &ctx.shop_id, "gst_report", "read")?;
    ctx.require_store_mutation()?;

    let clean_period = validate_yyyymm(period_yyyymm)?;
    let (from_ms, to_ms_excl) = ist_month_range_ms(&clean_period)?;

    let invoices = GstRepository::list_invoices_in_range(store, &ctx.shop_id, from_ms, to_ms_excl).await?;
    let notes = GstRepository::list_credit_notes_in_range(store, &ctx.shop_id, from_ms, to_ms_excl).await?;
    let withholdings = GstRepository::list_withholding_in_range(store, &ctx.shop_id, from_ms, to_ms_excl).await?;

    let (mut b2b, mut b2cl, mut b2cs, mut exp, mut sez, mut eco95, mut nil) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

    let (mut out_taxable, mut net_cgst, mut net_sgst, mut net_igst, mut net_cess, mut total_tcs, mut total_tds) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64);

    for inv in &invoices {
        out_taxable = add_i64(out_taxable, inv.taxable_minor)?;
        net_cgst = add_i64(net_cgst, inv.cgst_minor)?;
        net_sgst = add_i64(net_sgst, inv.sgst_minor)?;
        net_igst = add_i64(net_igst, inv.igst_minor)?;
        net_cess = add_i64(net_cess, inv.cess_minor)?;
        total_tcs = add_i64(total_tcs, inv.tcs_minor)?;
        total_tds = add_i64(total_tds, inv.tds_minor)?;

        let row = gstr1_inv_json(inv);
        match inv.gstr_section {
            GstrSection::B2b => b2b.push(row),
            GstrSection::B2cl => b2cl.push(row),
            GstrSection::B2cs => b2cs.push(row),
            GstrSection::Expwp | GstrSection::Expwop => exp.push(row),
            GstrSection::Sezwp | GstrSection::Sezwop => sez.push(row),
            GstrSection::Eco95 => eco95.push(row),
            GstrSection::NilExemptNongst | GstrSection::Cdnr | GstrSection::Cdnur => nil.push(row),
        }
    }

    let (mut cdnr, mut cdnur) = (Vec::new(), Vec::new());
    for cn in &notes {
        let sign = if cn.note_kind == NoteKind::DebitNote { 1_i64 } else { -1_i64 };
        out_taxable = out_taxable.checked_add(sign * cn.taxable_minor).ok_or(EngineError::MathOverflow)?;
        net_cgst = net_cgst.checked_add(sign * cn.cgst_minor).ok_or(EngineError::MathOverflow)?;
        net_sgst = net_sgst.checked_add(sign * cn.sgst_minor).ok_or(EngineError::MathOverflow)?;
        net_igst = net_igst.checked_add(sign * cn.igst_minor).ok_or(EngineError::MathOverflow)?;
        net_cess = net_cess.checked_add(sign * cn.cess_minor).ok_or(EngineError::MathOverflow)?;

        let note_row = json!({
            "nt_num": cn.note_number,
            "ntty": if cn.note_kind == NoteKind::DebitNote { "D" } else { "C" },
            "buyer_gstin": cn.buyer_gstin,
            "pos": cn.buyer_state_code,
            "txval_paise": cn.taxable_minor,
            "camt_paise": cn.cgst_minor,
            "samt_paise": cn.sgst_minor,
            "iamt_paise": cn.igst_minor,
            "csamt_paise": cn.cess_minor,
            "val_paise": cn.total_minor
        });
        if cn.gstr_section == GstrSection::Cdnr { cdnr.push(note_row); } else { cdnur.push(note_row); }
    }

    let gstr3b = Gstr3bSummaryDto {
        outward_taxable_minor: out_taxable, net_cgst_minor: net_cgst, net_sgst_minor: net_sgst,
        net_igst_minor: net_igst, net_cess_minor: net_cess, total_tcs_minor: total_tcs, total_tds_minor: total_tds,
    };

    let hsn_merged = merge_monthly_hsn_summary(&invoices)?;
    let (b2b_count, b2cl_count, b2cs_count, exp_count, sez_count, cdnr_count, cdnur_count) =
        (b2b.len(), b2cl.len(), b2cs.len(), exp.len(), sez.len(), cdnr.len(), cdnur.len());

    let gstr1_portal_json = json!({
        "fp": clean_period,
        "b2b": b2b,
        "b2cl": b2cl,
        "b2cs": b2cs,
        "exp": exp,
        "sez": sez,
        "cdnr": cdnr,
        "cdnur": cdnur,
        "eco_9_5": eco95,
        "nil": nil,
        "hsn": { "data": hsn_merged },
        "gstr3b_net_3_1": gstr3b
    });

    let tally_safe_csv = build_formula_safe_csv(&invoices, &notes);
    let tally_safe_xml = build_tally_safe_xml(&invoices, &notes);
    let workbook_xlsx_bytes = build_ca_xlsx_workbook(&invoices, &notes, &hsn_merged, &gstr3b, &withholdings)?;

    let mut hasher = Sha256::new();
    let json_bytes = serde_json::to_vec(&gstr1_portal_json).map_err(|e| EngineError::Permanent(e.to_string()))?;
    hasher.update(&json_bytes);
    hasher.update(tally_safe_csv.as_bytes());
    hasher.update(&workbook_xlsx_bytes);
    let payload_sha256: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();

    let batch_id = CaExportBatchId::new();
    let net_tax_minor = net_cgst.checked_add(net_sgst).and_then(|s| s.checked_add(net_igst)).and_then(|s| s.checked_add(net_cess)).ok_or(EngineError::MathOverflow)?;
    let stmt = SqlStmt::new(
        "INSERT INTO ca_export_batches (
            id, shop_id, period_yyyymm, b2b_count, b2cl_count, b2cs_count, exp_count, sez_count,
            cdnr_count, cdnur_count, outward_taxable_minor, net_tax_minor, payload_sha256, created_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&batch_id).into(), (&ctx.shop_id).into(), clean_period.clone().into(),
            (b2b_count as i64).into(), (b2cl_count as i64).into(), (b2cs_count as i64).into(),
            (exp_count as i64).into(), (sez_count as i64).into(), (cdnr_count as i64).into(),
            (cdnur_count as i64).into(), out_taxable.into(), net_tax_minor.into(),
            payload_sha256.clone().into(), now_ms.into(),
        ],
    );
    let mutation = OutboxMutation::named(
        "tax.ca_pack.exported",
        json!({ "shop_id": ctx.shop_id, "batch_id": batch_id, "period_yyyymm": clean_period, "sha256": payload_sha256 }),
    );
    commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

    Ok(CaMonthlyPackDto {
        batch_id, period_yyyymm: clean_period, b2b_count, b2cl_count, b2cs_count, exp_count,
        sez_count, cdnr_count, cdnur_count, gstr3b, gstr1_portal_json, tally_safe_csv,
        tally_safe_xml, workbook_xlsx_bytes, payload_sha256,
    })
}

fn gstr1_inv_json(inv: &GstInvoiceDto) -> Value {
    json!({
        "inum": inv.invoice_number,
        "idt": crate::einvoice::ist_ddmmyyyy_from_ms(inv.issued_at_ms),
        "ctin": inv.buyer_gstin,
        "pos": inv.buyer_state_code,
        "rchrg": if inv.is_reverse_charge { "Y" } else { "N" },
        "sply_ty": inv.supply_type.as_str(),
        "txval_paise": inv.taxable_minor,
        "camt_paise": inv.cgst_minor,
        "samt_paise": inv.sgst_minor,
        "iamt_paise": inv.igst_minor,
        "csamt_paise": inv.cess_minor,
        "val_paise": inv.total_minor
    })
}
