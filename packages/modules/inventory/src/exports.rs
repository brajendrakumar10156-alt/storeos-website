//! Formula-injection-guarded `.xlsx` inventory stock workbook exporter.

use crate::models::InventoryItemDto;
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook};
use storeos_kernel::types::EngineError;
#[cfg(feature = "exports")]
use storeos_mod_common::sanitize_csv_cell;

/// Exports multi-location inventory items into a pure-Rust `.xlsx` Excel workbook (`PK\x03\x04`).
#[cfg(feature = "exports")]
pub fn export_items_xlsx(items: &[InventoryItemDto]) -> Result<Vec<u8>, EngineError> {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();
    let headers = [
        "sku",
        "title",
        "unit_scale",
        "stocked",
        "reserved",
        "available",
        "low_stock_threshold",
        "hs_code",
        "origin_country",
    ];
    for (col, h) in headers.iter().enumerate() {
        let col_u16 = u16::try_from(col).map_err(|_| EngineError::MathOverflow)?;
        ws.write_string_with_format(0, col_u16, *h, &bold)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
    }

    for (idx, item) in items.iter().take(5_000).enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        let stocked: i64 = item.location_levels.iter().map(|l| l.stocked_quantity).sum();
        let reserved: i64 = item.location_levels.iter().map(|l| l.reserved_quantity).sum();
        let avail: i64 = item.location_levels.iter().map(|l| l.available_quantity).sum();

        ws.write_string(r, 0, sanitize_csv_cell(&item.sku))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 1, sanitize_csv_cell(item.title.as_deref().unwrap_or("")))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 2, item.unit_scale.as_str())
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_number(r, 3, stocked as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_number(r, 4, reserved as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_number(r, 5, avail as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_number(r, 6, item.low_stock_threshold as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 7, sanitize_csv_cell(item.hs_code.as_deref().unwrap_or("")))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(
            r,
            8,
            sanitize_csv_cell(item.origin_country.as_deref().unwrap_or("")),
        )
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    }
    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(not(feature = "exports"))]
pub fn export_items_xlsx(_items: &[InventoryItemDto]) -> Result<Vec<u8>, EngineError> {
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "Inventory XLSX export requires crate feature 'exports' or HeavyJobRunner".to_string(),
    })
}
