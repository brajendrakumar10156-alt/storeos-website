//! RBAC-masked, formula-injection-guarded `.xlsx` exporters for `notifications` and CRM `mail_threads`.

use crate::models::{MailThreadDto, NotificationRecordDto};
#[cfg(feature = "exports")]
use rust_xlsxwriter::{Format, Workbook};
#[cfg(feature = "exports")]
use serde_json::Value;
use storeos_kernel::types::{EngineError, RequestContext};
#[cfg(feature = "exports")]
use storeos_mod_common::{sanitize_csv_cell, to_filtered_json};
use storeos_mod_common::guard_read;

#[cfg(feature = "exports")]
pub fn export_notifications_xlsx(
    ctx: &RequestContext,
    records: &[NotificationRecordDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification", "read")?;
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();
    let headers = [
        "id",
        "lane",
        "channel",
        "provider",
        "is_byo",
        "credit_deducted",
        "template_key",
        "from_addr",
        "to_masked",
        "status",
        "external_id",
        "created_at_ms",
    ];
    for (col, h) in headers.iter().enumerate() {
        let col_u16 = u16::try_from(col).map_err(|_| EngineError::MathOverflow)?;
        ws.write_string_with_format(0, col_u16, *h, &bold)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
    }
    for (idx, n) in records.iter().take(5_000).enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        let cells = [
            n.id.as_str(),
            n.lane.as_str(),
            n.channel.as_str(),
            n.provider.as_str(),
            if n.is_byo { "BYO" } else { "PLATFORM" },
        ];
        for (c, v) in cells.iter().enumerate() {
            let col_u16 = u16::try_from(c).map_err(|_| EngineError::MathOverflow)?;
            ws.write_string(r, col_u16, *v)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
        }
        ws.write_number(r, 5, n.credit_deducted as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 6, sanitize_csv_cell(&n.template_key))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 7, sanitize_csv_cell(&n.from_addr))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 8, sanitize_csv_cell(&n.to_masked))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 9, n.status.as_str())
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 10, sanitize_csv_cell(n.external_id.as_deref().unwrap_or("")))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_number(r, 11, n.created_at_ms as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
    }
    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(not(feature = "exports"))]
pub fn export_notifications_xlsx(
    ctx: &RequestContext,
    _records: &[NotificationRecordDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification", "read")?;
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "Notifications XLSX export requires crate feature 'exports' or HeavyJobRunner".to_string(),
    })
}

#[cfg(feature = "exports")]
pub fn export_threads_xlsx(
    ctx: &RequestContext,
    threads: &[MailThreadDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mailbox_thread", "read")?;
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();
    let headers = [
        "id",
        "status",
        "customer_email",
        "order_id",
        "subject",
        "snippet_160",
        "message_count",
        "last_message_at_ms",
    ];
    for (col, h) in headers.iter().enumerate() {
        let col_u16 = u16::try_from(col).map_err(|_| EngineError::MathOverflow)?;
        ws.write_string_with_format(0, col_u16, *h, &bold)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
    }
    for (idx, t) in threads.iter().take(5_000).enumerate() {
        let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
        let filtered = to_filtered_json(ctx, t)?;
        let email = filtered
            .get("customer_email")
            .and_then(Value::as_str)
            .unwrap_or("[REDACTED]");
        ws.write_string(r, 0, t.id.as_str())
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 1, t.status.as_str())
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 2, sanitize_csv_cell(email))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 3, sanitize_csv_cell(t.order_id.as_deref().unwrap_or("")))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 4, sanitize_csv_cell(&t.subject))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_string(r, 5, sanitize_csv_cell(&t.snippet_160))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_number(r, 6, t.message_count as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        ws.write_number(r, 7, t.last_message_at_ms as f64)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
    }
    wb.save_to_buffer()
        .map_err(|e| EngineError::Permanent(e.to_string()))
}

#[cfg(not(feature = "exports"))]
pub fn export_threads_xlsx(
    ctx: &RequestContext,
    _threads: &[MailThreadDto],
) -> Result<Vec<u8>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mailbox_thread", "read")?;
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "Mailbox threads XLSX export requires crate feature 'exports' or HeavyJobRunner".to_string(),
    })
}
