//! RBAC-redacted `.xlsx` price sheet export (`rust_xlsxwriter`) with formula-injection protection.

#[cfg(feature = "exports")]
use crate::calculator::can_view_cost_and_margin;
use crate::models::HydratedPriceSetDto;
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook};
use storeos_kernel::types::{EngineError, RequestContext};
#[cfg(feature = "exports")]
use storeos_mod_common::sanitize_csv_cell;
use storeos_mod_common::guard_read;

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

/// Exports hydrated `PriceSet` rows into a formatted `.xlsx` sheet.
/// Never writes cost or margin columns unless `ctx.actor` holds cost/admin privilege.
#[cfg(feature = "exports")]
pub fn export_price_sheet_xlsx(
    ctx: &RequestContext,
    sets: &[HydratedPriceSetDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price_set", "read")?;
    let include_cost = can_view_cost_and_margin(&ctx.actor);

    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();

    let mut headers = vec![
        "price_set_id",
        "variant_id",
        "price_id",
        "price_list_id",
        "currency_code",
        "amount_minor",
        "raw_amount_str",
        "min_quantity",
        "max_quantity",
        "formula_mode",
        "seller_id",
    ];
    if include_cost {
        headers.extend(["cost_minor", "min_margin_minor", "max_margin_minor"]);
    }
    for (c, hdr) in headers.iter().enumerate() {
        write_cell_str(ws, 0, c, hdr, Some(&bold))?;
    }

    let mut row_idx: u32 = 1;
    for set in sets {
        for p in &set.prices {
            if row_idx > 10_000 {
                break;
            }
            let mut cells = vec![
                set.price_set.id.as_str().to_string(),
                set.price_set.variant_id.as_str().to_string(),
                p.id.as_str().to_string(),
                p.price_list_id
                    .as_ref()
                    .map(|id| id.as_str().to_string())
                    .unwrap_or_default(),
                p.currency_code.as_str().to_string(),
                p.amount_minor.to_string(),
                sanitize_csv_cell(&p.raw_amount_str),
                p.min_quantity.to_string(),
                p.max_quantity.map(|m| m.to_string()).unwrap_or_default(),
                p.formula_mode.as_str().to_string(),
                p.seller_id
                    .as_ref()
                    .map(|s| s.as_str().to_string())
                    .unwrap_or_default(),
            ];
            if include_cost {
                cells.push(p.cost_minor.map(|v| v.to_string()).unwrap_or_default());
                cells.push(p.min_margin_minor.map(|v| v.to_string()).unwrap_or_default());
                cells.push(p.max_margin_minor.map(|v| v.to_string()).unwrap_or_default());
            }
            for (c, val) in cells.iter().enumerate() {
                write_cell_str(ws, row_idx, c, &sanitize_csv_cell(val), None)?;
            }
            row_idx = row_idx.saturating_add(1);
        }
    }

    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(not(feature = "exports"))]
pub fn export_price_sheet_xlsx(
    ctx: &RequestContext,
    _sets: &[HydratedPriceSetDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price_set", "read")?;
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "XLSX price sheet generation requires crate feature 'exports' or HeavyJobRunner".to_string(),
    })
}
