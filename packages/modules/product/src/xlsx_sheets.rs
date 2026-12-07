//! Styled `.xlsx` workbook exporters with Schema Compiler (`[+ Add Column]`),
//! `property_labels` column renaming, and merchant bulk-import template generation.

use crate::models::{CustomSchemaFieldDto, ProductDto};
use crate::smart_grid::PropertyLabelDto;
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook};
#[cfg(feature = "exports")]
use std::collections::HashMap;
use storeos_kernel::types::EngineError;
#[cfg(feature = "exports")]
use storeos_mod_common::sanitize_csv_cell;

#[cfg(feature = "exports")]
fn write_cell_str(
    ws: &mut rust_xlsxwriter::Worksheet,
    row: u32,
    col: usize,
    text: &str,
    fmt: Option<&Format>,
) -> Result<(), EngineError> {
    let col_u16 = u16::try_from(col).map_err(|_| EngineError::MathOverflow)?;
    match fmt {
        Some(f) => ws.write_string_with_format(row, col_u16, text, f),
        None => ws.write_string(row, col_u16, text),
    }
    .map(|_| ())
    .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(feature = "exports")]
fn format_custom_val(val: Option<&serde_json::Value>) -> String {
    match val {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => sanitize_csv_cell(s),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(other) => sanitize_csv_cell(&other.to_string()),
    }
}

/// Exports products + Schema Compiler custom columns + `property_labels` headers into `.xlsx`.
#[cfg(feature = "exports")]
pub fn export_products_xlsx_with_schema(
    products: &[ProductDto],
    schema_columns: &[CustomSchemaFieldDto],
    labels: &[PropertyLabelDto],
) -> Result<Vec<u8>, EngineError> {
    let label_map: HashMap<&str, &str> = labels
        .iter()
        .map(|l| (l.property_key.as_str(), l.display_label.as_str()))
        .collect();
    let resolve_hdr = |key: &'static str| -> String {
        sanitize_csv_cell(label_map.get(key).copied().unwrap_or(key))
    };

    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();

    let base_keys = [
        "id",
        "title",
        "handle",
        "status",
        "sku",
        "mrp_minor",
        "hs_code",
        "origin_country",
    ];
    for (idx, k) in base_keys.iter().enumerate() {
        write_cell_str(ws, 0, idx, &resolve_hdr(k), Some(&bold))?;
    }
    for (offset, col) in schema_columns.iter().enumerate() {
        let display = label_map
            .get(col.column_key.as_str())
            .copied()
            .unwrap_or(col.label.as_str());
        write_cell_str(
            ws,
            0,
            base_keys.len() + offset,
            &sanitize_csv_cell(display),
            Some(&bold),
        )?;
    }

    for (r_idx, p) in products.iter().take(5_000).enumerate() {
        let r = u32::try_from(r_idx + 1).map_err(|_| EngineError::MathOverflow)?;
        let sku = p.variants.first().and_then(|v| v.sku.as_deref()).unwrap_or("");
        let mrp = p.mrp_minor.map(|m| m.0.to_string()).unwrap_or_default();
        let row_vals = [
            p.id.as_str().to_string(),
            sanitize_csv_cell(&p.title),
            sanitize_csv_cell(&p.handle),
            p.status.as_str().to_string(),
            sanitize_csv_cell(sku),
            mrp,
            sanitize_csv_cell(p.hs_code.as_deref().unwrap_or("")),
            sanitize_csv_cell(p.origin_country.as_deref().unwrap_or("")),
        ];
        for (c, val) in row_vals.iter().enumerate() {
            write_cell_str(ws, r, c, val, None)?;
        }
        for (offset, col) in schema_columns.iter().enumerate() {
            let formatted = format_custom_val(p.custom_fields.get(&col.column_key));
            write_cell_str(ws, r, base_keys.len() + offset, &formatted, None)?;
        }
    }

    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

/// Generates a starter Excel bulk-import `.xlsx` template prefilled with standard + custom columns.
#[cfg(feature = "exports")]
pub fn export_import_template_xlsx(
    schema_columns: &[CustomSchemaFieldDto],
) -> Result<Vec<u8>, EngineError> {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();
    let headers = ["title", "handle", "sku", "mrp_minor", "hs_code", "origin_country"];
    for (c, h) in headers.iter().enumerate() {
        write_cell_str(ws, 0, c, h, Some(&bold))?;
    }
    for (offset, col) in schema_columns.iter().enumerate() {
        write_cell_str(
            ws,
            0,
            headers.len() + offset,
            &sanitize_csv_cell(&col.column_key),
            Some(&bold),
        )?;
    }
    let sample = ["Banarasi Kurta", "banarasi-kurta", "KUR-001", "199900", "6204", "IN"];
    for (c, s) in sample.iter().enumerate() {
        write_cell_str(ws, 1, c, s, None)?;
    }
    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(not(feature = "exports"))]
pub fn export_products_xlsx_with_schema(
    _products: &[ProductDto],
    _schema_columns: &[CustomSchemaFieldDto],
    _labels: &[PropertyLabelDto],
) -> Result<Vec<u8>, EngineError> {
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "Product schema XLSX export requires crate feature 'exports' or HeavyJobRunner".to_string(),
    })
}

#[cfg(not(feature = "exports"))]
pub fn export_import_template_xlsx(
    _schema_columns: &[CustomSchemaFieldDto],
) -> Result<Vec<u8>, EngineError> {
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "Product template XLSX export requires crate feature 'exports' or HeavyJobRunner".to_string(),
    })
}
