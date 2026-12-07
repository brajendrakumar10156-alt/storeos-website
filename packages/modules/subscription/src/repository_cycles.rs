//! D1/SQLite repository layer for `storeos-subscription` (Part 2: Cycles, Invoices, Counters, Events, Webhooks).

use crate::decoders_cycles::{decode_cycle_row, decode_event_row, decode_invoice_row};
use crate::engine_tax_invoice::format_subscription_invoice_number;
use crate::models_ops::{SubscriptionCycleDto, SubscriptionEventDto, SubscriptionInvoiceDto};
use crate::repository::{opt_i64_sql, opt_str_sql};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    EngineError, ShopId, SubscriptionCycleId, SubscriptionId, UlidId,
};
use storeos_mod_common::{compute_india_fy_label, row_i64, row_str};

pub struct SubscriptionCycleRepository;

impl SubscriptionCycleRepository {
    /// Atomically allocates the next gapless fiscal invoice number (`{prefix}/{FY}/{SEQ:04}`) with OCC.
    pub async fn allocate_next_invoice_number(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        prefix: &str,
        issued_at_ms: i64,
        tz_offset_secs: i32,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        let fy_label = compute_india_fy_label(issued_at_ms, tz_offset_secs)?;
        let clean_prefix = prefix.trim();
        let norm_prefix = if clean_prefix.is_empty() { "SUB" } else { clean_prefix };
        let seed_id = UlidId::new();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT OR IGNORE INTO subscription_invoice_counters (id, shop_id, fiscal_year, prefix, next_seq, version, updated_at_ms) VALUES (?, ?, ?, ?, 1, 1, ?)",
                vec![seed_id.as_str().into(), shop_id.into(), fy_label.as_str().into(), norm_prefix.into(), now_ms.into()],
            )])
            .await?;

        let row = store
            .query_one_opt(
                "SELECT id, next_seq, version FROM subscription_invoice_counters WHERE shop_id = ? AND fiscal_year = ? AND prefix = ? LIMIT 1",
                vec![shop_id.into(), fy_label.as_str().into(), norm_prefix.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "subscription_invoice_counter".to_string(),
                id: format!("{shop_id}:{fy_label}"),
            })?;
        let cid = row_str(&row, "id")?;
        let seq = row_i64(&row, "next_seq")?;
        let ver = row_i64(&row, "version")?;

        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE subscription_invoice_counters SET next_seq = next_seq + 1, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
                vec![now_ms.into(), cid.into(), shop_id.into(), ver.into()],
            )])
            .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Subscription invoice sequence contention; retry allocation".to_string(),
            });
        }
        Ok(format_subscription_invoice_number(norm_prefix, &fy_label, seq))
    }

    pub async fn find_cycle_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cycle_id: &SubscriptionCycleId,
    ) -> Result<Option<SubscriptionCycleDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM subscription_cycles WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), cycle_id.into()],
            )
            .await?;
        row.as_ref().map(decode_cycle_row).transpose()
    }

    pub async fn find_latest_cycle_for_sub(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<Option<SubscriptionCycleDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM subscription_cycles WHERE shop_id = ? AND subscription_id = ? ORDER BY cycle_number DESC LIMIT 1",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        row.as_ref().map(decode_cycle_row).transpose()
    }

    pub async fn find_cycle_by_idempotency_key(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idempotency_key: &str,
    ) -> Result<Option<SubscriptionCycleDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM subscription_cycles WHERE shop_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(decode_cycle_row).transpose()
    }

    pub async fn next_cycle_number(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(MAX(cycle_number), 0) AS max_num FROM subscription_cycles WHERE shop_id = ? AND subscription_id = ?",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        let max_num = row.as_ref().and_then(|r| row_i64(r, "max_num").ok()).unwrap_or(0);
        max_num.checked_add(1).ok_or(EngineError::MathOverflow)
    }

    pub async fn list_cycles(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<Vec<SubscriptionCycleDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM subscription_cycles WHERE shop_id = ? AND subscription_id = ? ORDER BY cycle_number DESC LIMIT 100",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_cycle_row).collect()
    }

    pub async fn list_invoices(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<Vec<SubscriptionInvoiceDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM subscription_invoices WHERE shop_id = ? AND subscription_id = ? ORDER BY issued_at_ms ASC LIMIT 100",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_invoice_row).collect()
    }

    pub async fn list_events(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<Vec<SubscriptionEventDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM subscription_events WHERE shop_id = ? AND subscription_id = ? ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_event_row).collect()
    }

    pub fn insert_cycle_stmt(c: &SubscriptionCycleDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO subscription_cycles (
                id, shop_id, subscription_id, cycle_number, cycle_kind, idempotency_key, status,
                period_start_ms, period_end_ms, due_at_ms, pre_debit_notified_at_ms, pre_debit_notification_id,
                charge_mode, fallback_cit_reason, currency_code, subtotal_minor, discount_minor,
                proration_credit_applied_minor, late_fee_minor, taxable_minor, cgst_minor, sgst_minor,
                igst_minor, cess_minor, round_off_minor, total_due_minor, amount_paid_minor, credit_generated_minor,
                payment_collection_id, payment_session_id, payment_id, provider_payment_ref, external_invoice_id,
                order_id, gst_invoice_id, attempt_count, next_retry_at_ms, last_error_code, last_error_message,
                paid_at_ms, version, created_at_ms, updated_at_ms
            ) VALUES (
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
            )",
            vec![
                (&c.id).into(),
                (&c.shop_id).into(),
                (&c.subscription_id).into(),
                c.cycle_number.into(),
                c.cycle_kind.as_str().into(),
                c.idempotency_key.as_str().into(),
                c.status.as_str().into(),
                c.period_start_ms.into(),
                c.period_end_ms.into(),
                c.due_at_ms.into(),
                opt_i64_sql(c.pre_debit_notified_at_ms),
                opt_str_sql(c.pre_debit_notification_id.as_deref()),
                c.charge_mode.as_str().into(),
                opt_str_sql(c.fallback_cit_reason.as_deref()),
                c.currency_code.as_str().into(),
                c.subtotal_minor.0.into(),
                c.discount_minor.0.into(),
                c.proration_credit_applied_minor.0.into(),
                c.late_fee_minor.0.into(),
                c.taxable_minor.0.into(),
                c.cgst_minor.0.into(),
                c.sgst_minor.0.into(),
                c.igst_minor.0.into(),
                c.cess_minor.0.into(),
                c.round_off_minor.into(),
                c.total_due_minor.0.into(),
                c.amount_paid_minor.0.into(),
                c.credit_generated_minor.0.into(),
                c.payment_collection_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                c.payment_session_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                c.payment_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                opt_str_sql(c.provider_payment_ref.as_deref()),
                opt_str_sql(c.external_invoice_id.as_deref()),
                c.order_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                c.gst_invoice_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                i64::from(c.attempt_count).into(),
                opt_i64_sql(c.next_retry_at_ms),
                opt_str_sql(c.last_error_code.as_deref()),
                opt_str_sql(c.last_error_message.as_deref()),
                opt_i64_sql(c.paid_at_ms),
                c.version.into(),
                c.created_at_ms.into(),
                c.updated_at_ms.into(),
            ],
        )
    }

    pub fn insert_invoice_stmt(inv: &SubscriptionInvoiceDto) -> Result<SqlStmt, EngineError> {
        let lines_json = serde_json::to_string(&inv.lines).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let hsn_json = serde_json::to_string(&inv.hsn_summary).map_err(|e| EngineError::Permanent(e.to_string()))?;
        Ok(SqlStmt::new(
            "INSERT INTO subscription_invoices (
                id, shop_id, subscription_id, cycle_id, invoice_number, status, issued_at_ms, due_at_ms, paid_at_ms,
                currency_code, supply_type, seller_state_code, buyer_state_code, seller_gstin, buyer_gstin,
                lines_json, hsn_summary_json, taxable_minor, cgst_minor, sgst_minor, igst_minor, cess_minor,
                round_off_minor, late_fee_minor, total_minor, outstanding_minor, credit_note_total_minor,
                order_id, gst_invoice_id, version, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&inv.id).into(),
                (&inv.shop_id).into(),
                (&inv.subscription_id).into(),
                (&inv.cycle_id).into(),
                inv.invoice_number.as_str().into(),
                inv.status.as_str().into(),
                inv.issued_at_ms.into(),
                inv.due_at_ms.into(),
                opt_i64_sql(inv.paid_at_ms),
                inv.currency_code.as_str().into(),
                inv.supply_type.as_str().into(),
                inv.seller_state_code.as_str().into(),
                inv.buyer_state_code.as_str().into(),
                opt_str_sql(inv.seller_gstin.as_deref()),
                opt_str_sql(inv.buyer_gstin.as_deref()),
                lines_json.into(),
                hsn_json.into(),
                inv.taxable_minor.0.into(),
                inv.cgst_minor.0.into(),
                inv.sgst_minor.0.into(),
                inv.igst_minor.0.into(),
                inv.cess_minor.0.into(),
                inv.round_off_minor.into(),
                inv.late_fee_minor.0.into(),
                inv.total_minor.0.into(),
                inv.outstanding_minor.0.into(),
                inv.credit_note_total_minor.0.into(),
                inv.order_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                inv.gst_invoice_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                inv.version.into(),
                inv.created_at_ms.into(),
                inv.updated_at_ms.into(),
            ],
        ))
    }

    pub fn insert_event_stmt(ev: &SubscriptionEventDto) -> Result<SqlStmt, EngineError> {
        let json = serde_json::to_string(&ev.payload).map_err(|e| EngineError::Permanent(e.to_string()))?;
        Ok(SqlStmt::new(
            "INSERT INTO subscription_events (id, shop_id, subscription_id, cycle_id, event_kind, actor_label, summary, payload_json, created_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&ev.id).into(),
                (&ev.shop_id).into(),
                (&ev.subscription_id).into(),
                ev.cycle_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                ev.event_kind.as_str().into(),
                ev.actor_label.as_str().into(),
                ev.summary.as_str().into(),
                json.into(),
                ev.created_at_ms.into(),
            ],
        ))
    }
}
