//! D1/SQLite repository for `194-O` LDC certificates, partner payout batches & revenue snapshots.

use crate::decoders_ledger::{
    decode_ldc_row, decode_payout_batch_row, decode_revenue_snapshot_row,
};
use crate::models::PlatformPayoutStatus;
use crate::models_ledger::{PlatformLowerDeductionCertDto, PlatformPayoutBatchDto};
use crate::models_ops::PlatformRevenueSnapshotDto;
use crate::repository::{opt_i64_sql, opt_str_sql, ser_json};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    CurrencyCode, EngineError, Paise, PlatformLdcId, PlatformPartnerId, PlatformPayoutBatchId,
};
use storeos_mod_common::row_i64;

pub struct PlatformPayoutRepository;

impl PlatformPayoutRepository {
    pub fn insert_ldc_stmt(cert: &PlatformLowerDeductionCertDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_lower_deduction_certs (
                id, partner_id, fy_label, certificate_no, tds_section,
                concessional_rate_bps, limit_minor, utilized_minor,
                valid_from_ms, valid_until_ms, version
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&cert.id).into(),
                (&cert.partner_id).into(),
                cert.fy_label.as_str().into(),
                cert.certificate_no.as_str().into(),
                cert.tds_section.as_str().into(),
                i64::from(cert.concessional_rate_bps).into(),
                cert.limit_minor.0.into(),
                cert.utilized_minor.0.into(),
                cert.valid_from_ms.into(),
                cert.valid_until_ms.into(),
                cert.version.into(),
            ],
        )
    }

    pub async fn find_active_ldc_for_partner(
        store: &dyn SqlStore,
        partner_id: &PlatformPartnerId,
        fy_label: &str,
        now_ms: i64,
    ) -> Result<Option<PlatformLowerDeductionCertDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_lower_deduction_certs
                 WHERE partner_id = ? AND fy_label = ?
                 AND valid_from_ms <= ? AND valid_until_ms >= ?
                 AND utilized_minor < limit_minor
                 ORDER BY concessional_rate_bps ASC LIMIT 1",
                vec![
                    partner_id.into(),
                    fy_label.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )
            .await?;
        row.as_ref().map(decode_ldc_row).transpose()
    }

    pub async fn find_ldc_by_id(
        store: &dyn SqlStore,
        ldc_id: &PlatformLdcId,
    ) -> Result<Option<PlatformLowerDeductionCertDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_lower_deduction_certs WHERE id = ? LIMIT 1",
                vec![ldc_id.into()],
            )
            .await?;
        row.as_ref().map(decode_ldc_row).transpose()
    }

    pub fn utilize_ldc_stmt(
        ldc_id: &PlatformLdcId,
        delta_minor: Paise,
        expected_version: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_lower_deduction_certs
             SET utilized_minor = utilized_minor + ?, version = version + 1
             WHERE id = ? AND version = ? AND utilized_minor + ? <= limit_minor",
            vec![
                delta_minor.0.into(),
                ldc_id.into(),
                expected_version.into(),
                delta_minor.0.into(),
            ],
        )
    }

    pub fn restore_ldc_stmt(
        ldc_id: &PlatformLdcId,
        delta_minor: Paise,
        expected_version: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_lower_deduction_certs
             SET utilized_minor = MAX(0, utilized_minor - ?), version = version + 1
             WHERE id = ? AND version = ?",
            vec![delta_minor.0.into(), ldc_id.into(), expected_version.into()],
        )
    }

    pub async fn find_payout_batch_by_id(
        store: &dyn SqlStore,
        batch_id: &PlatformPayoutBatchId,
    ) -> Result<Option<PlatformPayoutBatchDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_payout_batches WHERE id = ? LIMIT 1",
                vec![batch_id.into()],
            )
            .await?;
        row.as_ref().map(decode_payout_batch_row).transpose()
    }

    pub async fn find_payout_batch_by_idem(
        store: &dyn SqlStore,
        idempotency_key: &str,
    ) -> Result<Option<PlatformPayoutBatchDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_payout_batches WHERE idempotency_key = ? LIMIT 1",
                vec![idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(decode_payout_batch_row).transpose()
    }

    pub async fn has_unresolved_payout_batch(
        store: &dyn SqlStore,
        partner_id: &PlatformPartnerId,
    ) -> Result<bool, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id FROM platform_payout_batches WHERE partner_id = ? AND status = 'UNRESOLVED' LIMIT 1",
                vec![partner_id.into()],
            )
            .await?;
        Ok(row.is_some())
    }

    pub async fn sum_current_period_overage_rev(
        store: &dyn SqlStore,
        currency_code: CurrencyCode,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(SUM(current_period_overage_minor), 0) AS ov
                 FROM platform_usage_wallets WHERE currency_code = ?",
                vec![currency_code.as_str().into()],
            )
            .await?;
        Ok(row.as_ref().and_then(|r| row_i64(r, "ov").ok()).unwrap_or(0))
    }

    pub fn insert_payout_batch_stmt(b: &PlatformPayoutBatchDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_payout_batches (
                id, partner_id, shop_id, fy_label, currency_code, gross_share_minor,
                reversal_offset_minor, fee_tax_deducted_minor, tds_minor, ldc_id,
                ldc_utilized_minor, net_payout_minor, receivable_carried_minor, status,
                provider_payout_ref, utr_reference, idempotency_key, error_message,
                version, created_at_ms, settled_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&b.id).into(),
                (&b.partner_id).into(),
                b.shop_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                b.fy_label.as_str().into(),
                b.currency_code.as_str().into(),
                b.gross_share_minor.0.into(),
                b.reversal_offset_minor.0.into(),
                b.fee_tax_deducted_minor.0.into(),
                b.tds_minor.0.into(),
                b.ldc_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                b.ldc_utilized_minor.0.into(),
                b.net_payout_minor.0.into(),
                b.receivable_carried_minor.0.into(),
                b.status.as_str().into(),
                opt_str_sql(b.provider_payout_ref.as_deref()),
                opt_str_sql(b.utr_reference.as_deref()),
                b.idempotency_key.as_str().into(),
                opt_str_sql(b.error_message.as_deref()),
                b.version.into(),
                b.created_at_ms.into(),
                opt_i64_sql(b.settled_at_ms),
            ],
        )
    }

    pub fn update_payout_batch_outcome_stmt(
        b: &PlatformPayoutBatchDto,
        expected_version: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_payout_batches
             SET status = ?, provider_payout_ref = ?, utr_reference = ?, error_message = ?,
                 settled_at_ms = ?, version = version + 1
             WHERE id = ? AND version = ?",
            vec![
                b.status.as_str().into(),
                opt_str_sql(b.provider_payout_ref.as_deref()),
                opt_str_sql(b.utr_reference.as_deref()),
                opt_str_sql(b.error_message.as_deref()),
                opt_i64_sql(b.settled_at_ms),
                (&b.id).into(),
                expected_version.into(),
            ],
        )
    }

    pub async fn aggregate_ledger_totals(
        store: &dyn SqlStore,
        currency_code: CurrencyCode,
    ) -> Result<(i64, i64), EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(SUM(platform_fee_minor), 0) AS fees,
                        COALESCE(SUM(partner_share_minor), 0) AS shares
                 FROM platform_fee_ledger_entries
                 WHERE currency_code = ? AND status != 'SUPERSEDED'",
                vec![currency_code.as_str().into()],
            )
            .await?;
        let fees = row.as_ref().and_then(|r| row_i64(r, "fees").ok()).unwrap_or(0);
        let shares = row.as_ref().and_then(|r| row_i64(r, "shares").ok()).unwrap_or(0);
        Ok((fees, shares))
    }

    pub async fn sum_paid_payout_tds(
        store: &dyn SqlStore,
        currency_code: CurrencyCode,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(SUM(tds_minor), 0) AS tds FROM platform_payout_batches
                 WHERE currency_code = ? AND status = ?",
                vec![
                    currency_code.as_str().into(),
                    PlatformPayoutStatus::Paid.as_str().into(),
                ],
            )
            .await?;
        Ok(row.as_ref().and_then(|r| row_i64(r, "tds").ok()).unwrap_or(0))
    }

    pub fn upsert_revenue_snapshot_stmt(
        s: &PlatformRevenueSnapshotDto,
    ) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_revenue_snapshots (
                day_key, currency_code, total_tenants, trial_tenants, active_paid_tenants,
                active_free_tenants, past_due_tenants, halted_tenants, mrr_minor, arr_minor,
                arpu_minor, overage_rev_minor, gmv_fee_rev_minor, creator_rev_share_minor,
                tds_withheld_minor, plan_breakdown_json, computed_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(day_key, currency_code) DO UPDATE SET
                total_tenants = excluded.total_tenants,
                trial_tenants = excluded.trial_tenants,
                active_paid_tenants = excluded.active_paid_tenants,
                active_free_tenants = excluded.active_free_tenants,
                past_due_tenants = excluded.past_due_tenants,
                halted_tenants = excluded.halted_tenants,
                mrr_minor = excluded.mrr_minor,
                arr_minor = excluded.arr_minor,
                arpu_minor = excluded.arpu_minor,
                overage_rev_minor = excluded.overage_rev_minor,
                gmv_fee_rev_minor = excluded.gmv_fee_rev_minor,
                creator_rev_share_minor = excluded.creator_rev_share_minor,
                tds_withheld_minor = excluded.tds_withheld_minor,
                plan_breakdown_json = excluded.plan_breakdown_json,
                computed_at_ms = excluded.computed_at_ms",
            vec![
                s.day_key.as_str().into(),
                s.currency_code.as_str().into(),
                i64::try_from(s.total_tenants)
                    .map_err(|_| EngineError::MathOverflow)?
                    .into(),
                i64::try_from(s.trial_tenants)
                    .map_err(|_| EngineError::MathOverflow)?
                    .into(),
                i64::try_from(s.active_paid_tenants)
                    .map_err(|_| EngineError::MathOverflow)?
                    .into(),
                i64::try_from(s.active_free_tenants)
                    .map_err(|_| EngineError::MathOverflow)?
                    .into(),
                i64::try_from(s.past_due_tenants)
                    .map_err(|_| EngineError::MathOverflow)?
                    .into(),
                i64::try_from(s.halted_tenants)
                    .map_err(|_| EngineError::MathOverflow)?
                    .into(),
                s.mrr_minor.0.into(),
                s.arr_minor.0.into(),
                s.arpu_minor.0.into(),
                s.overage_rev_minor.0.into(),
                s.gmv_fee_rev_minor.0.into(),
                s.creator_rev_share_minor.0.into(),
                s.tds_withheld_minor.0.into(),
                ser_json(&s.plan_breakdown)?.into(),
                s.computed_at_ms.into(),
            ],
        ))
    }

    pub async fn find_revenue_snapshot(
        store: &dyn SqlStore,
        day_key: &str,
        currency_code: CurrencyCode,
    ) -> Result<Option<PlatformRevenueSnapshotDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_revenue_snapshots WHERE day_key = ? AND currency_code = ? LIMIT 1",
                vec![day_key.into(), currency_code.as_str().into()],
            )
            .await?;
        row.as_ref().map(decode_revenue_snapshot_row).transpose()
    }
}
