//! Multi-sheet `.xlsx` CA Workbook generator (`Invoices`, `CreditDebitNotes`, `HsnSummary`,
//! `Gstr3bNet`, `TdsTcsLedger`), CSV formula-injection sanitizer & Tally XML serializer (`storeos-tax`).

use crate::einvoice::ist_ddmmyyyy_from_ms;
use crate::engine_calc::add_i64;
use crate::models_gst::{GstCreditNoteDto, GstInvoiceDto, HsnSummaryEntry, NoteKind};
#[cfg(feature = "exports")]
use crate::models_gst_inputs::{Gstr3bSummaryDto, TaxWithholdingEntryDto};
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook, Worksheet};
use std::collections::BTreeMap;
use storeos_kernel::types::EngineError;
use storeos_mod_common::{escape_xml, format_csv_row, sanitize_csv_cell};

#[cfg(feature = "exports")]
fn write_headers(ws: &mut Worksheet, headers: &[&str], bold: &Format) -> Result<(), EngineError> {
    for (col, h) in headers.iter().enumerate() {
        let c = u16::try_from(col).map_err(|_| EngineError::MathOverflow)?;
        ws.write_string_with_format(0, c, *h, bold)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
    }
    Ok(())
}

#[cfg(feature = "exports")]
fn write_safe_str(ws: &mut Worksheet, row: u32, col: u16, raw: &str) -> Result<(), EngineError> {
    ws.write_string(row, col, sanitize_csv_cell(raw))
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    Ok(())
}

#[cfg(feature = "exports")]
fn write_inr_num(ws: &mut Worksheet, row: u32, col: u16, minor: i64) -> Result<(), EngineError> {
    ws.write_number(row, col, (minor as f64) / 100.0)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    Ok(())
}

#[cfg(feature = "exports")]
pub(crate) fn build_ca_xlsx_workbook(
    invoices: &[GstInvoiceDto],
    notes: &[GstCreditNoteDto],
    hsn: &[HsnSummaryEntry],
    gstr3b: &Gstr3bSummaryDto,
    withholdings: &[TaxWithholdingEntryDto],
) -> Result<Vec<u8>, EngineError> {
    let mut wb = Workbook::new();
    let bold = Format::new().set_bold();

    let ws_inv = wb.add_worksheet();
    ws_inv.set_name("Invoices").map_err(|e| EngineError::Permanent(e.to_string()))?;
    write_headers(ws_inv, &["InvoiceNo", "Date", "Section", "BuyerName", "BuyerGSTIN", "TaxableINR", "CGST", "SGST", "IGST", "Cess", "TotalINR"], &bold)?;
    for (idx, inv) in invoices.iter().enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        write_safe_str(ws_inv, r, 0, &inv.invoice_number)?;
        write_safe_str(ws_inv, r, 1, &ist_ddmmyyyy_from_ms(inv.issued_at_ms))?;
        write_safe_str(ws_inv, r, 2, inv.gstr_section.as_str())?;
        write_safe_str(ws_inv, r, 3, &inv.buyer_snapshot.legal_name)?;
        write_safe_str(ws_inv, r, 4, inv.buyer_gstin.as_deref().unwrap_or("URP"))?;
        write_inr_num(ws_inv, r, 5, inv.taxable_minor)?;
        write_inr_num(ws_inv, r, 6, inv.cgst_minor)?;
        write_inr_num(ws_inv, r, 7, inv.sgst_minor)?;
        write_inr_num(ws_inv, r, 8, inv.igst_minor)?;
        write_inr_num(ws_inv, r, 9, inv.cess_minor)?;
        write_inr_num(ws_inv, r, 10, inv.total_minor)?;
    }

    let ws_cn = wb.add_worksheet();
    ws_cn.set_name("CreditDebitNotes").map_err(|e| EngineError::Permanent(e.to_string()))?;
    write_headers(ws_cn, &["NoteNo", "Date", "Kind", "Section", "Reason", "BuyerGSTIN", "TaxableINR", "CGST", "SGST", "IGST", "TotalINR"], &bold)?;
    for (idx, cn) in notes.iter().enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        write_safe_str(ws_cn, r, 0, &cn.note_number)?;
        write_safe_str(ws_cn, r, 1, &ist_ddmmyyyy_from_ms(cn.issued_at_ms))?;
        write_safe_str(ws_cn, r, 2, if cn.note_kind == NoteKind::DebitNote { "DEBIT_NOTE" } else { "CREDIT_NOTE" })?;
        write_safe_str(ws_cn, r, 3, cn.gstr_section.as_str())?;
        write_safe_str(ws_cn, r, 4, &cn.reason)?;
        write_safe_str(ws_cn, r, 5, cn.buyer_gstin.as_deref().unwrap_or("URP"))?;
        write_inr_num(ws_cn, r, 6, cn.taxable_minor)?;
        write_inr_num(ws_cn, r, 7, cn.cgst_minor)?;
        write_inr_num(ws_cn, r, 8, cn.sgst_minor)?;
        write_inr_num(ws_cn, r, 9, cn.igst_minor)?;
        write_inr_num(ws_cn, r, 10, cn.total_minor)?;
    }

    let ws_hsn = wb.add_worksheet();
    ws_hsn.set_name("HsnSummary").map_err(|e| EngineError::Permanent(e.to_string()))?;
    write_headers(ws_hsn, &["HSN_SAC", "Service", "GstPct", "Qty", "TaxableINR", "CGST", "SGST", "IGST", "Cess"], &bold)?;
    for (idx, h) in hsn.iter().enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        write_safe_str(ws_hsn, r, 0, &h.hsn_code)?;
        write_safe_str(ws_hsn, r, 1, if h.is_service { "Y" } else { "N" })?;
        ws_hsn.write_number(r, 2, (h.gst_rate_ppm as f64) / 10_000.0).map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws_hsn.write_number(r, 3, h.total_qty as f64).map_err(|e| EngineError::Permanent(e.to_string()))?;
        write_inr_num(ws_hsn, r, 4, h.taxable_minor)?;
        write_inr_num(ws_hsn, r, 5, h.cgst_minor)?;
        write_inr_num(ws_hsn, r, 6, h.sgst_minor)?;
        write_inr_num(ws_hsn, r, 7, h.igst_minor)?;
        write_inr_num(ws_hsn, r, 8, h.cess_minor)?;
    }

    let ws_3b = wb.add_worksheet();
    ws_3b.set_name("Gstr3bNet").map_err(|e| EngineError::Permanent(e.to_string()))?;
    write_headers(ws_3b, &["Metric", "AmountINR"], &bold)?;
    let metrics = [
        ("OutwardTaxableNet", gstr3b.outward_taxable_minor),
        ("NetCGST", gstr3b.net_cgst_minor),
        ("NetSGST", gstr3b.net_sgst_minor),
        ("NetIGST", gstr3b.net_igst_minor),
        ("NetCess", gstr3b.net_cess_minor),
        ("TotalTCS", gstr3b.total_tcs_minor),
        ("TotalTDS", gstr3b.total_tds_minor),
    ];
    for (idx, (label, val)) in metrics.iter().enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        write_safe_str(ws_3b, r, 0, label)?;
        write_inr_num(ws_3b, r, 1, *val)?;
    }

    let ws_wh = wb.add_worksheet();
    ws_wh.set_name("TdsTcsLedger").map_err(|e| EngineError::Permanent(e.to_string()))?;
    write_headers(ws_wh, &["FY", "Section", "PANMasked", "Status", "BaseINR", "WithheldINR"], &bold)?;
    for (idx, w) in withholdings.iter().enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        write_safe_str(ws_wh, r, 0, &w.financial_year)?;
        write_safe_str(ws_wh, r, 1, &w.section_code)?;
        write_safe_str(ws_wh, r, 2, &w.pan_number_masked)?;
        write_safe_str(ws_wh, r, 3, w.status.as_str())?;
        write_inr_num(ws_wh, r, 4, w.taxable_base_minor)?;
        write_inr_num(ws_wh, r, 5, w.withheld_minor)?;
    }

    wb.save_to_buffer().map_err(|e| EngineError::Permanent(format!("Failed generating XLSX: {e}")))
}

#[cfg(not(feature = "exports"))]
pub(crate) fn build_ca_xlsx_workbook(
    _invoices: &[GstInvoiceDto],
    _notes: &[GstCreditNoteDto],
    _hsn: &[HsnSummaryEntry],
    _gstr3b: &crate::models_gst_inputs::Gstr3bSummaryDto,
    _withholdings: &[crate::models_gst_inputs::TaxWithholdingEntryDto],
) -> Result<Vec<u8>, EngineError> {
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "CA XLSX workbook generation is offloaded to HeavyJobRunner on slim Free-Tier builds".to_string(),
    })
}

pub(crate) fn build_formula_safe_csv(invoices: &[GstInvoiceDto], notes: &[GstCreditNoteDto]) -> String {
    let mut lines = vec![format_csv_row(&[
        "DocType", "DocNo", "Date", "Section", "BuyerName", "BuyerGSTIN", "TaxablePaise", "TotalPaise",
    ])];
    for inv in invoices {
        let fields = [
            "INV".to_string(),
            sanitize_csv_cell(&inv.invoice_number),
            ist_ddmmyyyy_from_ms(inv.issued_at_ms),
            inv.gstr_section.as_str().to_string(),
            sanitize_csv_cell(&inv.buyer_snapshot.legal_name),
            sanitize_csv_cell(inv.buyer_gstin.as_deref().unwrap_or("URP")),
            inv.taxable_minor.to_string(),
            inv.total_minor.to_string(),
        ];
        lines.push(format_csv_row(&fields.iter().map(String::as_str).collect::<Vec<_>>()));
    }
    for cn in notes {
        let kind = if cn.note_kind == NoteKind::DebitNote { "DBN" } else { "CRN" };
        let fields = [
            kind.to_string(),
            sanitize_csv_cell(&cn.note_number),
            ist_ddmmyyyy_from_ms(cn.issued_at_ms),
            cn.gstr_section.as_str().to_string(),
            sanitize_csv_cell(&cn.reason),
            sanitize_csv_cell(cn.buyer_gstin.as_deref().unwrap_or("URP")),
            cn.taxable_minor.to_string(),
            cn.total_minor.to_string(),
        ];
        lines.push(format_csv_row(&fields.iter().map(String::as_str).collect::<Vec<_>>()));
    }
    lines.join("\n")
}

pub(crate) fn build_tally_safe_xml(invoices: &[GstInvoiceDto], notes: &[GstCreditNoteDto]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ENVELOPE><BODY><IMPORTDATA><REQUESTDATA>");
    for inv in invoices {
        out.push_str("<TALLYMESSAGE><VOUCHER VCHTYPE=\"Sales\">");
        out.push_str(&format!("<VOUCHERNUMBER>{}</VOUCHERNUMBER>", escape_xml(&inv.invoice_number)));
        out.push_str(&format!("<PARTYLEDGERNAME>{}</PARTYLEDGERNAME>", escape_xml(&inv.buyer_snapshot.legal_name)));
        out.push_str(&format!("<AMOUNT>{}</AMOUNT>", inv.total_minor));
        out.push_str("</VOUCHER></TALLYMESSAGE>");
    }
    for cn in notes {
        let vtype = if cn.note_kind == NoteKind::DebitNote { "Debit Note" } else { "Credit Note" };
        out.push_str(&format!("<TALLYMESSAGE><VOUCHER VCHTYPE=\"{vtype}\">"));
        out.push_str(&format!("<VOUCHERNUMBER>{}</VOUCHERNUMBER>", escape_xml(&cn.note_number)));
        out.push_str(&format!("<NARRATION>{}</NARRATION>", escape_xml(&cn.reason)));
        out.push_str(&format!("<AMOUNT>{}</AMOUNT>", cn.total_minor));
        out.push_str("</VOUCHER></TALLYMESSAGE>");
    }
    out.push_str("</REQUESTDATA></IMPORTDATA></BODY></ENVELOPE>");
    out
}

pub(crate) fn merge_monthly_hsn_summary(invoices: &[GstInvoiceDto]) -> Result<Vec<HsnSummaryEntry>, EngineError> {
    let mut map: BTreeMap<(String, bool, i64), HsnSummaryEntry> = BTreeMap::new();
    for inv in invoices {
        for h in &inv.hsn_summary {
            let e = map.entry((h.hsn_code.clone(), h.is_service, h.gst_rate_ppm)).or_insert_with(|| HsnSummaryEntry {
                hsn_code: h.hsn_code.clone(), is_service: h.is_service, gst_rate_ppm: h.gst_rate_ppm,
                total_qty: 0, taxable_minor: 0, cgst_minor: 0, sgst_minor: 0, igst_minor: 0, cess_minor: 0,
            });
            e.total_qty = add_i64(e.total_qty, h.total_qty)?;
            e.taxable_minor = add_i64(e.taxable_minor, h.taxable_minor)?;
            e.cgst_minor = add_i64(e.cgst_minor, h.cgst_minor)?;
            e.sgst_minor = add_i64(e.sgst_minor, h.sgst_minor)?;
            e.igst_minor = add_i64(e.igst_minor, h.igst_minor)?;
            e.cess_minor = add_i64(e.cess_minor, h.cess_minor)?;
        }
    }
    Ok(map.into_values().collect())
}
