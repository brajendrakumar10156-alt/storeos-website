//! Pure-Rust A4 & 80mm Thermal POS GST Invoice PDF Renderer (`pdf-writer`, zero native deps, WASM-safe).

#[cfg(feature = "exports")]
use crate::einvoice::ist_ddmmyyyy_from_ms;
#[cfg(feature = "exports")]
use crate::models_gst::{IrnStatus, TaxSupplyType};
use crate::models_gst::{DocumentKind, GstInvoiceDto, GstInvoiceLineDto};
#[cfg(feature = "exports")]
use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str};
use storeos_kernel::types::{EngineError, RequestContext};
use storeos_mod_common::guard_read;

pub fn document_kind_title(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::TaxInvoice => "TAX INVOICE",
        DocumentKind::BillOfSupply => "BILL OF SUPPLY",
        DocumentKind::InvoiceCumBillOfSupply => "INVOICE-CUM-BILL OF SUPPLY",
        DocumentKind::SelfInvoice => "SELF-INVOICE (RCM)",
    }
}

#[cfg(feature = "exports")]
fn fmt_inr(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.abs();
    format!("INR {sign}{}.{:02}", abs / 100, abs % 100)
}

#[cfg(feature = "exports")]
fn ascii_safe(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c == '₹' {
                ' '
            } else if c.is_ascii() && !c.is_control() {
                c
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(feature = "exports")]
fn draw_text(content: &mut Content, font: Name<'_>, size: f32, x: f32, y: f32, text: &str) {
    let clean = ascii_safe(text);
    content.begin_text();
    content.set_font(font, size);
    content.next_line(x, y);
    content.show(Str(clean.as_bytes()));
    content.end_text();
}

#[cfg(feature = "exports")]
pub fn render_a4_gst_invoice_pdf(
    ctx: &RequestContext,
    invoice: &GstInvoiceDto,
    lines: &[GstInvoiceLineDto],
    copy_legend: &str,
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "gst_invoice", "read")?;
    if invoice.shop_id != ctx.shop_id {
        return Err(EngineError::Forbidden {
            resource: "gst_invoice".to_string(),
            operation: "read".to_string(),
        });
    }

    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let page_tree_id = Ref::new(2);
    let page_id = Ref::new(3);
    let f_reg_id = Ref::new(4);
    let f_bold_id = Ref::new(5);
    let content_id = Ref::new(6);
    let f_reg = Name(b"F1");
    let f_bold = Name(b"F2");

    pdf.catalog(catalog_id).pages(page_tree_id);
    pdf.pages(page_tree_id).kids([page_id]).count(1);
    let mut page = pdf.page(page_id);
    page.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
    page.parent(page_tree_id);
    page.contents(content_id);
    let mut resources = page.resources();
    let mut fonts = resources.fonts();
    fonts.pair(f_reg, f_reg_id);
    fonts.pair(f_bold, f_bold_id);
    fonts.finish();
    resources.finish();
    page.finish();

    pdf.type1_font(f_reg_id).base_font(Name(b"Helvetica"));
    pdf.type1_font(f_bold_id).base_font(Name(b"Helvetica-Bold"));

    let mut content = Content::new();
    let mut y = 800.0_f32;
    let title = document_kind_title(invoice.document_kind);
    draw_text(&mut content, f_bold, 15.0, 40.0, y, title);
    draw_text(&mut content, f_reg, 9.0, 390.0, y, copy_legend);
    y -= 22.0;

    draw_text(
        &mut content,
        f_bold,
        10.0,
        40.0,
        y,
        &format!(
            "Invoice No: {}   Date: {}   FY: {}",
            invoice.invoice_number,
            ist_ddmmyyyy_from_ms(invoice.issued_at_ms),
            invoice.fiscal_year
        ),
    );
    y -= 16.0;

    let seller_gstin = invoice.seller_gstin.as_deref().unwrap_or("UNREGISTERED");
    draw_text(
        &mut content,
        f_reg,
        9.0,
        40.0,
        y,
        &format!(
            "Seller: {} | GSTIN: {} | State: {}",
            invoice.seller_snapshot.legal_name, seller_gstin, invoice.seller_state_code
        ),
    );
    y -= 14.0;
    draw_text(
        &mut content,
        f_reg,
        9.0,
        40.0,
        y,
        &format!(
            "Buyer: {} | GSTIN: {} | PoS State: {}",
            invoice.buyer_snapshot.legal_name,
            invoice.buyer_gstin.as_deref().unwrap_or("URP"),
            invoice.buyer_state_code
        ),
    );
    y -= 14.0;

    if invoice.is_reverse_charge {
        draw_text(&mut content, f_bold, 9.0, 40.0, y, "Tax is payable on Reverse Charge Basis");
        y -= 14.0;
    }
    if invoice.is_lut_wop {
        draw_text(
            &mut content,
            f_bold,
            9.0,
            40.0,
            y,
            "Supply meant for Export / SEZ under LUT without payment of IGST",
        );
        y -= 14.0;
    }
    if invoice.irn_status == IrnStatus::Generated
        && let Some(ref irn) = invoice.irn
    {
        draw_text(
            &mut content,
            f_reg,
            8.0,
            40.0,
            y,
            &format!("IRN: {} | Ack: {}", irn, invoice.ack_no.as_deref().unwrap_or("")),
        );
        y -= 14.0;
    }

    y -= 8.0;
    draw_text(&mut content, f_bold, 9.0, 40.0, y, "Line Items (SKU | HSN/SAC | Qty | Taxable | Tax | Total):");
    y -= 14.0;
    for l in lines.iter().take(24) {
        if y < 140.0 {
            break;
        }
        let line_tax = l.cgst_minor + l.sgst_minor + l.igst_minor + l.cess_minor;
        let row_txt = format!(
            "{} | {} | {} {} | Taxable {} | Tax {} | Total {}",
            l.sku,
            l.hsn_code,
            l.qty,
            l.uqc,
            fmt_inr(l.taxable_minor),
            fmt_inr(line_tax),
            fmt_inr(l.line_total_minor)
        );
        draw_text(&mut content, f_reg, 8.5, 40.0, y, &row_txt);
        y -= 12.0;
    }

    y -= 10.0;
    draw_text(&mut content, f_bold, 9.0, 40.0, y, "HSN Summary:");
    y -= 13.0;
    for h in invoice.hsn_summary.iter().take(10) {
        if y < 90.0 {
            break;
        }
        draw_text(
            &mut content,
            f_reg,
            8.0,
            40.0,
            y,
            &format!(
                "HSN {} | Qty {} | Taxable {} | CGST {} | SGST {} | IGST {}",
                h.hsn_code,
                h.total_qty,
                fmt_inr(h.taxable_minor),
                fmt_inr(h.cgst_minor),
                fmt_inr(h.sgst_minor),
                fmt_inr(h.igst_minor)
            ),
        );
        y -= 12.0;
    }

    y = y.min(130.0);
    draw_text(
        &mut content,
        f_bold,
        10.0,
        40.0,
        y,
        &format!(
            "Taxable: {}  CGST: {}  SGST: {}  IGST: {}  Total: {}",
            fmt_inr(invoice.taxable_minor),
            fmt_inr(invoice.cgst_minor),
            fmt_inr(invoice.sgst_minor),
            fmt_inr(invoice.igst_minor),
            fmt_inr(invoice.total_minor)
        ),
    );
    if let Some(ref upi) = invoice.upi_qr_payload {
        draw_text(&mut content, f_reg, 8.0, 40.0, y - 16.0, &format!("UPI QR: {upi}"));
    }

    pdf.stream(content_id, &content.finish());
    Ok(pdf.finish())
}

#[cfg(feature = "exports")]
pub fn render_thermal_80mm_pos_pdf(
    ctx: &RequestContext,
    invoice: &GstInvoiceDto,
    lines: &[GstInvoiceLineDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "gst_invoice", "read")?;
    if invoice.shop_id != ctx.shop_id {
        return Err(EngineError::Forbidden {
            resource: "gst_invoice".to_string(),
            operation: "read".to_string(),
        });
    }

    let page_h = 300.0_f32 + (lines.len() as f32) * 16.0;
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let page_tree_id = Ref::new(2);
    let page_id = Ref::new(3);
    let font_id = Ref::new(4);
    let content_id = Ref::new(5);
    let f1 = Name(b"F1");

    pdf.catalog(catalog_id).pages(page_tree_id);
    pdf.pages(page_tree_id).kids([page_id]).count(1);
    let mut page = pdf.page(page_id);
    page.media_box(Rect::new(0.0, 0.0, 226.77, page_h));
    page.parent(page_tree_id);
    page.contents(content_id);
    page.resources().fonts().pair(f1, font_id);
    page.finish();
    pdf.type1_font(font_id).base_font(Name(b"Helvetica"));

    let mut content = Content::new();
    let mut y = page_h - 24.0;
    draw_text(&mut content, f1, 10.0, 12.0, y, document_kind_title(invoice.document_kind));
    y -= 14.0;
    draw_text(&mut content, f1, 8.0, 12.0, y, &invoice.seller_snapshot.legal_name);
    y -= 12.0;
    draw_text(
        &mut content,
        f1,
        8.0,
        12.0,
        y,
        &format!("GSTIN: {} | Inv: {}", invoice.seller_gstin.as_deref().unwrap_or("-"), invoice.invoice_number),
    );
    y -= 14.0;
    for l in lines {
        draw_text(
            &mut content,
            f1,
            7.5,
            12.0,
            y,
            &format!("{} x{} [{}] {}", l.title, l.qty, l.hsn_code, fmt_inr(l.line_total_minor)),
        );
        y -= 12.0;
    }
    y -= 8.0;
    let tax_label = if matches!(invoice.supply_type, TaxSupplyType::InterstateIgst | TaxSupplyType::ExportWp) {
        format!("IGST {}", fmt_inr(invoice.igst_minor))
    } else {
        format!("CGST {} SGST {}", fmt_inr(invoice.cgst_minor), fmt_inr(invoice.sgst_minor))
    };
    draw_text(&mut content, f1, 8.0, 12.0, y, &tax_label);
    draw_text(&mut content, f1, 9.0, 12.0, y - 14.0, &format!("TOTAL: {}", fmt_inr(invoice.total_minor)));

    pdf.stream(content_id, &content.finish());
    Ok(pdf.finish())
}

#[cfg(not(feature = "exports"))]
pub fn render_a4_gst_invoice_pdf(
    ctx: &RequestContext,
    _invoice: &GstInvoiceDto,
    _lines: &[GstInvoiceLineDto],
    _copy_legend: &str,
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "gst_invoice", "read")?;
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "GST A4 PDF generation moved to browser Client WASM / HeavyJobRunner on slim Free-Tier builds".to_string(),
    })
}

#[cfg(not(feature = "exports"))]
pub fn render_thermal_80mm_pos_pdf(
    ctx: &RequestContext,
    _invoice: &GstInvoiceDto,
    _lines: &[GstInvoiceLineDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "gst_invoice", "read")?;
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "80mm thermal PDF generation moved to browser Client WASM / HeavyJobRunner on slim Free-Tier builds".to_string(),
    })
}
