//! D1/SQLite repository for Rule 46(b) fiscal invoice counters, cycles, GST invoices, credit notes,
//! immutable platform events & webhook deduplication.

use crate::decoders_ledger::{decode_credit_note_row, decode_cycle_row, decode_invoice_row};
use crate::engine_tax_invoice::format_platform_doc_number;
use crate::models_ops::{PlatformCreditNoteDto, PlatformCycleDto, PlatformInvoiceDto};
use crate::repository::{opt_i64_sql, opt_str_sql, ser_json};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    EngineError, PlatformCycleId, PlatformInvoiceId, PlatformSubscriptionId, ShopId, UlidId,
};
use storeos_mod_common::{compute_india_fy_label, row_i64, row_str, IST_OFFSET_SECS};

pub struct PlatformCycleRepository;

impl PlatformCycleRepository {
    /// Atomically allocates the next gapless fiscal invoice/CN number (`{prefix}/{FY}/{SEQ:04}`) with OCC.
    pub async fn allocate_next_doc_number(
        store: &dyn SqlStore,
        seller_gstin_opt: Option<&str>,
        prefix: &str,
        issued_at_ms: i64,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        let fy_label = compute_india_fy_label(issued_at_ms, IST_OFFSET_SECS)?;
        let seller_key = seller_gstin_opt
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "UNREG".to_string());
        let clean_prefix = prefix.trim().to_ascii_uppercase();
        let norm_prefix = if clean_prefix.is_empty() {
            "BIL".to_string()
        } else {
            clean_prefix
        };
        let seed_id = UlidId::new();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT OR IGNORE INTO platform_invoice_counters
                 (id, seller_gstin_key, fiscal_year, prefix, next_seq, version, updated_at_ms)
                 VALUES (?, ?, ?, ?, 1, 1, ?)",
                vec![
                    seed_id.as_str().into(),
                    seller_key.as_str().into(),
                    fy_label.as_str().into(),
                    norm_prefix.as_str().into(),
                    now_ms.into(),
                ],
            )])
            .await?;

        let row = store
            .query_one_opt(
                "SELECT id, next_seq, version FROM platform_invoice_counters
                 WHERE seller_gstin_key = ? AND fiscal_year = ? AND prefix = ? LIMIT 1",
                vec![
                    seller_key.as_str().into(),
                    fy_label.as_str().into(),
                    norm_prefix.as_str().into(),
                ],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "platform_invoice_counter".to_string(),
                id: format!("{seller_key}:{fy_label}:{norm_prefix}"),
            })?;
        let cid = row_str(&row, "id")?;
        let seq = row_i64(&row, "next_seq")?;
        let ver = row_i64(&row, "version")?;

        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE platform_invoice_counters
                 SET next_seq = next_seq + 1, version = version + 1, updated_at_ms = ?
                 WHERE id = ? AND version = ?",
                vec![now_ms.into(), cid.into(), ver.into()],
            )])
            .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Platform invoice sequence contention; retry allocation".to_string(),
            });
        }
        format_platform_doc_number(&norm_prefix, &fy_label, seq)
    }

    pub async fn find_cycle_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cycle_id: &PlatformCycleId,
    ) -> Result<Option<PlatformCycleDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_cycles WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), cycle_id.into()],
            )
            .await?;
        row.as_ref().map(decode_cycle_row).transpose()
    }

    pub async fn find_cycle_by_idempotency(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idempotency_key: &str,
    ) -> Result<Option<PlatformCycleDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_cycles WHERE shop_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(decode_cycle_row).transpose()
    }

    pub async fn find_latest_cycle_for_sub(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &PlatformSubscriptionId,
    ) -> Result<Option<PlatformCycleDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_cycles WHERE shop_id = ? AND subscription_id = ? ORDER BY cycle_number DESC LIMIT 1",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        row.as_ref().map(decode_cycle_row).transpose()
    }

    pub async fn next_cycle_number(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &PlatformSubscriptionId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(MAX(cycle_number), 0) AS max_num FROM platform_cycles WHERE shop_id = ? AND subscription_id = ?",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        let max_num = row.as_ref().and_then(|r| row_i64(r, "max_num").ok()).unwrap_or(0);
        max_num.checked_add(1).ok_or(EngineError::MathOverflow)
    }

    pub async fn list_cycles_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<PlatformCycleDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_cycles WHERE shop_id = ? ORDER BY cycle_number DESC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_cycle_row).collect()
    }

    pub fn insert_cycle_stmt(c: &PlatformCycleDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_cycles (
                id, shop_id, subscription_id, cycle_number, cycle_kind, idempotency_key, status,
                period_start_ms, period_end_ms, due_at_ms, pre_debit_notified_at_ms, charge_mode,
                fallback_cit_reason, currency_code, base_minor, overage_minor, receivable_collected_minor,
                discount_minor, proration_credit_applied_minor, late_fee_minor, taxable_minor,
                cgst_minor, sgst_minor, igst_minor, round_off_minor, total_due_minor,
                amount_paid_minor, credit_generated_minor, payment_collection_id, provider_payment_ref,
                attempt_count, next_retry_at_ms, last_error_code, paid_at_ms, version, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
                c.charge_mode.as_str().into(),
                opt_str_sql(c.fallback_cit_reason.as_deref()),
                c.currency_code.as_str().into(),
                c.base_minor.0.into(),
                c.overage_minor.0.into(),
                c.receivable_collected_minor.0.into(),
                c.discount_minor.0.into(),
                c.proration_credit_applied_minor.0.into(),
                c.late_fee_minor.0.into(),
                c.taxable_minor.0.into(),
                c.cgst_minor.0.into(),
                c.sgst_minor.0.into(),
                c.igst_minor.0.into(),
                c.round_off_minor.into(),
                c.total_due_minor.0.into(),
                c.amount_paid_minor.0.into(),
                c.credit_generated_minor.0.into(),
                opt_str_sql(c.payment_collection_id.as_deref()),
                opt_str_sql(c.provider_payment_ref.as_deref()),
                i64::from(c.attempt_count).into(),
                opt_i64_sql(c.next_retry_at_ms),
                opt_str_sql(c.last_error_code.as_deref()),
                opt_i64_sql(c.paid_at_ms),
                c.version.into(),
                c.created_at_ms.into(),
                c.updated_at_ms.into(),
            ],
        )
    }

    pub fn update_cycle_stmt(c: &PlatformCycleDto, expected_version: i64) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_cycles SET
                status = ?, pre_debit_notified_at_ms = ?, charge_mode = ?, fallback_cit_reason = ?,
                amount_paid_minor = ?, credit_generated_minor = ?, payment_collection_id = ?,
                provider_payment_ref = ?, attempt_count = ?, next_retry_at_ms = ?,
                last_error_code = ?, paid_at_ms = ?, version = version + 1, updated_at_ms = ?
            WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                c.status.as_str().into(),
                opt_i64_sql(c.pre_debit_notified_at_ms),
                c.charge_mode.as_str().into(),
                opt_str_sql(c.fallback_cit_reason.as_deref()),
                c.amount_paid_minor.0.into(),
                c.credit_generated_minor.0.into(),
                opt_str_sql(c.payment_collection_id.as_deref()),
                opt_str_sql(c.provider_payment_ref.as_deref()),
                i64::from(c.attempt_count).into(),
                opt_i64_sql(c.next_retry_at_ms),
                opt_str_sql(c.last_error_code.as_deref()),
                opt_i64_sql(c.paid_at_ms),
                c.updated_at_ms.into(),
                (&c.id).into(),
                (&c.shop_id).into(),
                expected_version.into(),
            ],
        )
    }

    pub async fn find_invoice_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        invoice_id: &PlatformInvoiceId,
    ) -> Result<Option<PlatformInvoiceDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_invoices WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), invoice_id.into()],
            )
            .await?;
        row.as_ref().map(decode_invoice_row).transpose()
    }

    pub async fn find_invoice_by_cycle(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cycle_id: &PlatformCycleId,
    ) -> Result<Option<PlatformInvoiceDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_invoices WHERE shop_id = ? AND cycle_id = ? LIMIT 1",
                vec![shop_id.into(), cycle_id.into()],
            )
            .await?;
        row.as_ref().map(decode_invoice_row).transpose()
    }

    pub async fn find_invoice_by_wallet_entry(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        wallet_entry_id: &str,
    ) -> Result<Option<PlatformInvoiceDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_invoices WHERE shop_id = ? AND wallet_entry_id = ? LIMIT 1",
                vec![shop_id.into(), wallet_entry_id.into()],
            )
            .await?;
        row.as_ref().map(decode_invoice_row).transpose()
    }

    pub async fn list_invoices_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<PlatformInvoiceDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_invoices WHERE shop_id = ? ORDER BY issued_at_ms DESC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_invoice_row).collect()
    }

    pub fn insert_invoice_stmt(inv: &PlatformInvoiceDto) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_invoices (
                id, shop_id, subscription_id, cycle_id, wallet_entry_id, invoice_number,
                doc_kind, sac_code, gst_treatment, supply_type, currency_code,
                inr_equiv_total_paise, fx_rate_bps, seller_state_code, seller_gstin,
                buyer_state_code, buyer_country_code, buyer_gstin, lines_json,
                taxable_minor, cgst_minor, sgst_minor, igst_minor, round_off_minor,
                late_fee_minor, total_minor, outstanding_minor, credited_minor, status,
                issued_at_ms, due_at_ms, paid_at_ms, version, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&inv.id).into(),
                (&inv.shop_id).into(),
                inv.subscription_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                inv.cycle_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                opt_str_sql(inv.wallet_entry_id.as_deref()),
                inv.invoice_number.as_str().into(),
                inv.doc_kind.as_str().into(),
                inv.sac_code.as_str().into(),
                inv.gst_treatment.as_str().into(),
                inv.supply_type.as_str().into(),
                inv.currency_code.as_str().into(),
                inv.inr_equiv_total_paise.0.into(),
                i64::from(inv.fx_rate_bps).into(),
                inv.seller_state_code.as_str().into(),
                opt_str_sql(inv.seller_gstin.as_deref()),
                inv.buyer_state_code.as_str().into(),
                inv.buyer_country_code.as_str().into(),
                opt_str_sql(inv.buyer_gstin.as_deref()),
                ser_json(&inv.lines)?.into(),
                inv.taxable_minor.0.into(),
                inv.cgst_minor.0.into(),
                inv.sgst_minor.0.into(),
                inv.igst_minor.0.into(),
                inv.round_off_minor.into(),
                inv.late_fee_minor.0.into(),
                inv.total_minor.0.into(),
                inv.outstanding_minor.0.into(),
                inv.credited_minor.0.into(),
                inv.status.as_str().into(),
                inv.issued_at_ms.into(),
                inv.due_at_ms.into(),
                opt_i64_sql(inv.paid_at_ms),
                inv.version.into(),
                inv.created_at_ms.into(),
                inv.updated_at_ms.into(),
            ],
        ))
    }

    pub fn update_invoice_settlement_stmt(
        inv: &PlatformInvoiceDto,
        expected_version: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_invoices
             SET outstanding_minor = ?, credited_minor = ?, status = ?, paid_at_ms = ?,
                 version = version + 1, updated_at_ms = ?
             WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                inv.outstanding_minor.0.into(),
                inv.credited_minor.0.into(),
                inv.status.as_str().into(),
                opt_i64_sql(inv.paid_at_ms),
                inv.updated_at_ms.into(),
                (&inv.id).into(),
                (&inv.shop_id).into(),
                expected_version.into(),
            ],
        )
    }

    pub fn insert_credit_note_stmt(cn: &PlatformCreditNoteDto) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_credit_notes (
                id, shop_id, original_invoice_id, credit_note_number, adjustment_kind,
                reason, refund_mode, provider_refund_ref, taxable_minor, cgst_minor,
                sgst_minor, igst_minor, round_off_minor, total_minor, netted_lines_json,
                issued_at_ms, version
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&cn.id).into(),
                (&cn.shop_id).into(),
                (&cn.original_invoice_id).into(),
                cn.credit_note_number.as_str().into(),
                cn.adjustment_kind.as_str().into(),
                cn.reason.as_str().into(),
                cn.refund_mode.as_str().into(),
                opt_str_sql(cn.provider_refund_ref.as_deref()),
                cn.taxable_minor.0.into(),
                cn.cgst_minor.0.into(),
                cn.sgst_minor.0.into(),
                cn.igst_minor.0.into(),
                cn.round_off_minor.into(),
                cn.total_minor.0.into(),
                ser_json(&cn.netted_lines)?.into(),
                cn.issued_at_ms.into(),
                cn.version.into(),
            ],
        ))
    }

    pub async fn list_credit_notes_for_invoice(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        invoice_id: &PlatformInvoiceId,
    ) -> Result<Vec<PlatformCreditNoteDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_credit_notes WHERE shop_id = ? AND original_invoice_id = ? ORDER BY issued_at_ms ASC LIMIT 50",
                vec![shop_id.into(), invoice_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_credit_note_row).collect()
    }
}
