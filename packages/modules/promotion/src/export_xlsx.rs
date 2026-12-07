//! Formula-injection-safe `.xlsx` promotions ledger exporter (`rust_xlsxwriter`).

use crate::models_inputs::PromoExportRow;
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook, Worksheet};
use storeos_kernel::types::EngineError;
use storeos_mod_common::sanitize_csv_cell;

/// Neutralizes Excel formula prefixes (`=`, `+`, `-`, `@`, `\t`, `\r`) cleanly before workbook export.
pub fn sanitize_export_cell(raw: &str) -> String {
    sanitize_csv_cell(raw)
}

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
    ws.write_string(row, col, sanitize_export_cell(raw))
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    Ok(())
}

/// Generates an `.xlsx` workbook ledger of promotions and discounts with CSV/Excel formula neutralization.
#[cfg(feature = "exports")]
pub fn export_promotions_ledger_xlsx(
    title: &str,
    rows: &[PromoExportRow],
) -> Result<Vec<u8>, EngineError> {
    let mut wb = Workbook::new();
    let bold = Format::new().set_bold();
    let ws = wb.add_worksheet();
    let safe_title: String = sanitize_export_cell(title)
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | '*' | '?' | '/' | '\\' | ':'))
        .take(31)
        .collect();
    let sheet_name = if safe_title.trim().is_empty() {
        "Promotions".to_string()
    } else {
        safe_title
    };
    ws.set_name(&sheet_name)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;

    write_headers(
        ws,
        &[
            "PromotionCode",
            "PromoType",
            "Status",
            "UsageLimit",
            "UsedCount",
            "GstMode",
            "TotalDiscountINR",
            "BatchId",
        ],
        &bold,
    )?;

    for (idx, row) in rows.iter().enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        write_safe_str(ws, r, 0, &row.promotion_code)?;
        write_safe_str(ws, r, 1, &row.promo_type)?;
        write_safe_str(ws, r, 2, &row.status)?;
        match row.usage_limit {
            Some(lim) => {
                ws.write_number(r, 3, lim as f64)
                    .map_err(|e| EngineError::Permanent(e.to_string()))?;
            }
            None => {
                write_safe_str(ws, r, 3, "UNLIMITED")?;
            }
        }
        ws.write_number(r, 4, row.used_count as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        write_safe_str(ws, r, 5, &row.gst_mode)?;
        ws.write_number(r, 6, (row.total_discount_minor as f64) / 100.0)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        write_safe_str(
            ws,
            r,
            7,
            row.batch_id.as_ref().map_or("-", |b| b.as_str()),
        )?;
    }

    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(not(feature = "exports"))]
pub fn export_promotions_ledger_xlsx(
    _title: &str,
    _rows: &[PromoExportRow],
) -> Result<Vec<u8>, EngineError> {
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "XLSX promotions ledger requires crate feature 'exports' or HeavyJobRunner".to_string(),
    })
}
