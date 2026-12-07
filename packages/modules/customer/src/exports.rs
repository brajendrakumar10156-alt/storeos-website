//! RBAC-redacted `.xlsx` and formula-safe CSV customer exporters (`rust_xlsxwriter` + `format_csv_row`).

use crate::models::CustomerDto;
use crate::pii_crypto::{can_view_customer_pii, can_view_internal_risk_and_notes};
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook};
use storeos_kernel::types::{EngineError, RequestContext};
#[cfg(feature = "exports")]
use storeos_mod_common::sanitize_csv_cell;
use storeos_mod_common::{format_csv_row, guard_read};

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

pub fn export_customers_csv(
    ctx: &RequestContext,
    customers: &[CustomerDto],
) -> Result<String, EngineError> {
    guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    let allow_pii = can_view_customer_pii(&ctx.actor, None);
    let allow_risk = can_view_internal_risk_and_notes(&ctx.actor);

    let mut out = if allow_risk {
        format_csv_row(&[
            "id",
            "account_type",
            "status",
            "first_name",
            "last_name",
            "company_name",
            "email",
            "phone",
            "gstin",
            "order_count",
            "rto_risk_score",
        ])
    } else {
        format_csv_row(&[
            "id",
            "account_type",
            "status",
            "first_name",
            "last_name",
            "company_name",
            "email",
            "phone",
            "order_count",
        ])
    };

    for c in customers {
        let email = if allow_pii {
            c.email.as_deref().or(c.email_masked.as_deref()).unwrap_or("")
        } else {
            c.email_masked.as_deref().unwrap_or("")
        };
        let phone = if allow_pii {
            c.phone.as_deref().or(c.phone_masked.as_deref()).unwrap_or("")
        } else {
            c.phone_masked.as_deref().unwrap_or("")
        };
        let gstin = if allow_pii {
            c.gstin.as_deref().or(c.gstin_masked.as_deref()).unwrap_or("")
        } else {
            ""
        };
        let ord_cnt = c.order_count.to_string();
        if allow_risk {
            let risk = c.rto_risk_score.map(|r| r.to_string()).unwrap_or_default();
            out.push_str(&format_csv_row(&[
                c.id.as_str(),
                c.account_type.as_str(),
                c.status.as_str(),
                c.first_name.as_deref().unwrap_or(""),
                c.last_name.as_deref().unwrap_or(""),
                c.company_name.as_deref().unwrap_or(""),
                email,
                phone,
                gstin,
                &ord_cnt,
                &risk,
            ]));
        } else {
            out.push_str(&format_csv_row(&[
                c.id.as_str(),
                c.account_type.as_str(),
                c.status.as_str(),
                c.first_name.as_deref().unwrap_or(""),
                c.last_name.as_deref().unwrap_or(""),
                c.company_name.as_deref().unwrap_or(""),
                email,
                phone,
                &ord_cnt,
            ]));
        }
    }
    Ok(out)
}

#[cfg(feature = "exports")]
pub fn export_customers_xlsx(
    ctx: &RequestContext,
    customers: &[CustomerDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    let allow_pii = can_view_customer_pii(&ctx.actor, None);
    let allow_risk = can_view_internal_risk_and_notes(&ctx.actor);

    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();

    let mut headers = vec![
        "id",
        "account_type",
        "status",
        "first_name",
        "last_name",
        "company_name",
        "email",
        "phone",
        "order_count",
        "loyalty_points",
    ];
    if allow_risk {
        headers.extend(["gstin", "rto_risk_score", "internal_note"]);
    }
    for (col, hdr) in headers.iter().enumerate() {
        write_cell_str(ws, 0, col, hdr, Some(&bold))?;
    }

    for (idx, c) in customers.iter().take(10_000).enumerate() {
        let row_num = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        let email = if allow_pii {
            c.email.as_deref().or(c.email_masked.as_deref()).unwrap_or("")
        } else {
            c.email_masked.as_deref().unwrap_or("")
        };
        let phone = if allow_pii {
            c.phone.as_deref().or(c.phone_masked.as_deref()).unwrap_or("")
        } else {
            c.phone_masked.as_deref().unwrap_or("")
        };

        let mut cells = vec![
            c.id.as_str().to_string(),
            c.account_type.as_str().to_string(),
            c.status.as_str().to_string(),
            sanitize_csv_cell(c.first_name.as_deref().unwrap_or("")),
            sanitize_csv_cell(c.last_name.as_deref().unwrap_or("")),
            sanitize_csv_cell(c.company_name.as_deref().unwrap_or("")),
            sanitize_csv_cell(email),
            sanitize_csv_cell(phone),
            c.order_count.to_string(),
            c.loyalty_points.to_string(),
        ];
        if allow_risk {
            let gstin = if allow_pii {
                c.gstin.as_deref().or(c.gstin_masked.as_deref()).unwrap_or("")
            } else {
                c.gstin_masked.as_deref().unwrap_or("")
            };
            cells.push(sanitize_csv_cell(gstin));
            cells.push(c.rto_risk_score.map(|v| v.to_string()).unwrap_or_default());
            cells.push(sanitize_csv_cell(c.internal_note.as_deref().unwrap_or("")));
        }
        for (col, val) in cells.iter().enumerate() {
            write_cell_str(ws, row_num, col, &sanitize_csv_cell(val), None)?;
        }
    }

    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(not(feature = "exports"))]
pub fn export_customers_xlsx(
    ctx: &RequestContext,
    _customers: &[CustomerDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "XLSX generation is offloaded from slim Free-Tier Worker; enable crate feature 'exports' or dispatch via HeavyJobRunner".to_string(),
    })
}
