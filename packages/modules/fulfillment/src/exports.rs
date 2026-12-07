//! Vector PDF dispatch labels (`pdf-writer`) & formula-safe Excel CRF manifests (`rust_xlsxwriter`).

use crate::models::FulfillmentDto;
use crate::models_logistics::{CodRemittanceBatchDto, DispatchLabelInput};
#[cfg(feature = "exports")]
use crate::validators::validate_awb;
#[cfg(feature = "exports")]
use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str};
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook};
use storeos_kernel::types::{EngineError, RequestContext};
#[cfg(feature = "exports")]
use storeos_mod_common::{require_non_empty, sanitize_csv_cell};
use storeos_mod_common::guard_read;

pub struct FulfillmentExports;

impl FulfillmentExports {
    /// Renders an A4 Courier Dispatch Label (`595x842pt`, `%PDF-1.4`) with vector AWB bars & EWB/COD banner.
    #[cfg(feature = "exports")]
    pub fn render_a4_dispatch_label_pdf(
        ctx: &RequestContext,
        store_name: &str,
        label: &DispatchLabelInput,
    ) -> Result<Vec<u8>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "fulfillment", "read")?;
        let clean_store = require_non_empty(store_name, "INVALID_STORE_NAME", "Store name", 96)?;
        let clean_awb = validate_awb(&label.awb_number)?;

        let catalog_id = Ref::new(1);
        let page_tree_id = Ref::new(2);
        let page_id = Ref::new(3);
        let content_id = Ref::new(4);
        let font_id = Ref::new(5);
        let bold_id = Ref::new(6);

        let mut pdf = Pdf::new();
        pdf.catalog(catalog_id).pages(page_tree_id);
        pdf.pages(page_tree_id).kids([page_id]).count(1);

        let mut page = pdf.page(page_id);
        page.parent(page_tree_id);
        page.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
        page.contents(content_id);
        let mut res = page.resources();
        let mut fonts = res.fonts();
        fonts.pair(Name(b"F1"), font_id);
        fonts.pair(Name(b"F2"), bold_id);
        fonts.finish();
        res.finish();
        page.finish();

        pdf.type1_font(font_id).base_font(Name(b"Helvetica"));
        pdf.type1_font(bold_id).base_font(Name(b"Helvetica-Bold"));

        let mut content = Content::new();
        content.set_line_width(1.2);
        content.rect(36.0, 400.0, 523.0, 406.0);
        content.stroke();

        let mut bx = 56.0_f32;
        content.set_fill_rgb(0.0, 0.0, 0.0);
        for (idx, byte) in clean_awb.bytes().take(24).enumerate() {
            for bit in 0..5 {
                let is_bar = ((byte >> bit) & 1) == 1 || (idx + bit) % 3 == 0;
                let w = if (byte.wrapping_add(bit as u8) & 2) == 2 {
                    2.8
                } else {
                    1.4
                };
                if is_bar && bx + w < 520.0 {
                    content.rect(bx, 680.0, w, 46.0);
                    content.fill_nonzero();
                }
                bx += w + 1.5;
            }
        }

        let cod_banner = if label.collectable_cod_minor.0 > 0 {
            format!(
                "COD COLLECT: INR {}.{:02}",
                label.collectable_cod_minor.0 / 100,
                label.collectable_cod_minor.0 % 100
            )
        } else {
            "PREPAID - DO NOT COLLECT CASH".to_string()
        };

        content.begin_text();
        content.set_font(Name(b"F2"), 15.0);
        content.next_line(52.0, 774.0);
        content.show(Str(
            pdf_escape(&format!("{clean_store} | {}", label.carrier_name)).as_bytes(),
        ));
        content.set_font(Name(b"F1"), 11.0);
        content.next_line(0.0, -20.0);
        content.show(Str(pdf_escape(&format!(
            "Order: {} | Zone: {} | Gross: {}g | Chg: {}g | Box {}/{}",
            label.order_display_id,
            label.zone,
            label.weight_grams,
            label.chargeable_grams,
            label.box_index,
            label.total_boxes.max(1)
        ))
        .as_bytes()));
        content.next_line(0.0, -96.0);
        content.set_font(Name(b"F2"), 12.0);
        content.show(Str(pdf_escape(&format!("AWB: {clean_awb}")).as_bytes()));
        content.next_line(0.0, -24.0);
        content.show(Str(pdf_escape(&cod_banner).as_bytes()));
        content.set_font(Name(b"F1"), 11.0);
        content.next_line(0.0, -24.0);
        content.show(Str(
            pdf_escape(&format!("DELIVER TO: {}", label.buyer_name)).as_bytes(),
        ));
        content.next_line(0.0, -18.0);
        content.show(Str(
            pdf_escape(&format!("{} | PIN: {}", label.shipping_line, label.destination_pincode))
                .as_bytes(),
        ));
        if let Some(ref ewb) = label.ewb_number {
            content.next_line(0.0, -18.0);
            content.show(Str(pdf_escape(&format!("e-Waybill: {ewb}")).as_bytes()));
        }
        content.end_text();

        let stream = content.finish();
        pdf.stream(content_id, &stream);
        Ok(pdf.finish())
    }

    /// Exports COD CRF remittance reconciliation sheet (`.xlsx`) with CSV/Excel formula sanitization.
    #[cfg(feature = "exports")]
    pub fn export_cod_remittance_xlsx(
        ctx: &RequestContext,
        batch: &CodRemittanceBatchDto,
        fulfillments: &[FulfillmentDto],
    ) -> Result<Vec<u8>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "cod_remittance", "read")?;
        let mut wb = Workbook::new();
        let ws = wb.add_worksheet();
        let bold = Format::new().set_bold();

        let headers = [
            "CRF ID",
            "Bank UTR",
            "Provider",
            "Fulfillment ID",
            "AWB",
            "COD Paise",
            "Freight Paise",
            "Status",
        ];
        for (col, h) in headers.iter().enumerate() {
            let c = u16::try_from(col).map_err(|_| EngineError::MathOverflow)?;
            ws.write_string_with_format(0, c, *h, &bold)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
        }

        for (idx, f) in fulfillments.iter().enumerate() {
            let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
            ws.write_string(r, 0, sanitize_csv_cell(&batch.crf_id))
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ws.write_string(r, 1, sanitize_csv_cell(&batch.bank_utr))
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ws.write_string(r, 2, sanitize_csv_cell(&batch.provider_id))
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ws.write_string(r, 3, f.id.as_str())
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ws.write_string(
                r,
                4,
                sanitize_csv_cell(f.awb_number.as_deref().unwrap_or("")),
            )
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ws.write_number(r, 5, f.collectable_cod_minor.0 as f64)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ws.write_number(r, 6, f.freight_cost_minor.0 as f64)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ws.write_string(r, 7, f.status.as_str())
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
        }

        wb.save_to_buffer()
            .map_err(|e| EngineError::Permanent(format!("XLSX export error: {e}")))
    }

    #[cfg(not(feature = "exports"))]
    pub fn render_a4_dispatch_label_pdf(
        ctx: &RequestContext,
        _store_name: &str,
        _label: &DispatchLabelInput,
    ) -> Result<Vec<u8>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "fulfillment", "read")?;
        Err(EngineError::Validation {
            code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
            message: "Dispatch label PDF rendering moved to browser WASM / HeavyJobRunner on slim Free-Tier builds".to_string(),
        })
    }

    #[cfg(not(feature = "exports"))]
    pub fn export_cod_remittance_xlsx(
        ctx: &RequestContext,
        _batch: &CodRemittanceBatchDto,
        _fulfillments: &[FulfillmentDto],
    ) -> Result<Vec<u8>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "cod_remittance", "read")?;
        Err(EngineError::Validation {
            code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
            message: "COD CRF XLSX export requires crate feature 'exports' or HeavyJobRunner".to_string(),
        })
    }
}

#[cfg(feature = "exports")]
fn pdf_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() && !c.is_control() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}
