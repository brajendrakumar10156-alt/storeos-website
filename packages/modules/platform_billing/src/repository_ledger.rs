//! D1/SQLite repository for GMV fee rules, fee ledger entries, partners, `194-O` LDCs,
//! payout batches & daily revenue unit-economics snapshots.

use crate::decoders_ledger::{
    decode_fee_ledger_row, decode_fee_rule_row, decode_partner_row,
    decode_partner_sensitive_fields,
};
use crate::models::PlatformLedgerStatus;
use crate::models_ledger::{PlatformFeeLedgerEntryDto, PlatformFeeRuleDto, PlatformPartnerDto};
use crate::repository::{bool_sql, opt_paise_sql, opt_str_sql, ser_json};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    CurrencyCode, EngineError, Paise, PlatformPartnerId, PlatformPayoutBatchId, ShopId,
};

pub struct PlatformLedgerRepository;

impl PlatformLedgerRepository {
    pub async fn find_partner_by_id(
        store: &dyn SqlStore,
        partner_id: &PlatformPartnerId,
    ) -> Result<Option<PlatformPartnerDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_partners WHERE id = ? LIMIT 1",
                vec![partner_id.into()],
            )
            .await?;
        row.as_ref().map(decode_partner_row).transpose()
    }

    pub async fn find_partner_with_sensitive(
        store: &dyn SqlStore,
        partner_id: &PlatformPartnerId,
    ) -> Result<Option<(PlatformPartnerDto, Option<String>, Option<String>)>, EngineError> {
        let Some(row) = store
            .query_one_opt(
                "SELECT * FROM platform_partners WHERE id = ? LIMIT 1",
                vec![partner_id.into()],
            )
            .await?
        else {
            return Ok(None);
        };
        let dto = decode_partner_row(&row)?;
        let (pan_hmac, payout_sealed) = decode_partner_sensitive_fields(&row);
        Ok(Some((dto, pan_hmac, payout_sealed)))
    }

    pub async fn find_partner_by_slug(
        store: &dyn SqlStore,
        slug: &str,
    ) -> Result<Option<PlatformPartnerDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_partners WHERE slug = ? LIMIT 1",
                vec![slug.trim().to_ascii_lowercase().into()],
            )
            .await?;
        row.as_ref().map(decode_partner_row).transpose()
    }

    pub fn insert_partner_stmt(
        p: &PlatformPartnerDto,
        pan_hmac: Option<&str>,
        payout_account_sealed: Option<&str>,
    ) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_partners (
                id, shop_id, partner_kind, slug, legal_name, default_share_bps,
                platform_take_bps, min_payout_minor, receivable_balance_minor,
                tds_section, tds_rate_bps, no_pan_tds_rate_bps, pan_hmac,
                pan_masked, pan_entity_kind, payout_account_sealed, status,
                version, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&p.id).into(),
                p.shop_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                p.partner_kind.as_str().into(),
                p.slug.as_str().into(),
                p.legal_name.as_str().into(),
                i64::from(p.default_share_bps).into(),
                i64::from(p.platform_take_bps).into(),
                p.min_payout_minor.0.into(),
                p.receivable_balance_minor.0.into(),
                p.tds_section.as_str().into(),
                i64::from(p.tds_rate_bps).into(),
                i64::from(p.no_pan_tds_rate_bps).into(),
                opt_str_sql(pan_hmac),
                opt_str_sql(p.pan_masked.as_deref()),
                opt_str_sql(p.pan_entity_kind.as_deref()),
                opt_str_sql(payout_account_sealed),
                p.status.as_str().into(),
                p.version.into(),
                p.created_at_ms.into(),
                p.updated_at_ms.into(),
            ],
        )
    }

    pub fn update_partner_receivable_stmt(
        partner_id: &PlatformPartnerId,
        new_receivable_minor: Paise,
        expected_version: i64,
        now_ms: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_partners
             SET receivable_balance_minor = ?, version = version + 1, updated_at_ms = ?
             WHERE id = ? AND version = ?",
            vec![
                new_receivable_minor.0.into(),
                now_ms.into(),
                partner_id.into(),
                expected_version.into(),
            ],
        )
    }

    pub async fn list_active_fee_rules(
        store: &dyn SqlStore,
    ) -> Result<Vec<PlatformFeeRuleDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_fee_rules
                 WHERE is_active = 1 AND deleted_at_ms IS NULL
                 ORDER BY priority DESC, created_at_ms DESC LIMIT 200",
                vec![],
            )
            .await?;
        res.rows.iter().map(decode_fee_rule_row).collect()
    }

    pub fn insert_fee_rule_stmt(r: &PlatformFeeRuleDto) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_fee_rules (
                id, scope_kind, shop_id, plan_key, gateway_id, priority, fee_mode,
                fee_bps, flat_minor, min_fee_minor, max_fee_minor, tiers_json,
                currency_code, basis_include_tax, basis_include_shipping, promo_bearer,
                fee_gst_rate_bps, is_active, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                r.id.as_str().into(),
                r.scope_kind.as_str().into(),
                r.shop_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                opt_str_sql(r.plan_key.as_deref()),
                opt_str_sql(r.gateway_id.as_deref()),
                r.priority.into(),
                r.fee_mode.as_str().into(),
                i64::from(r.fee_bps).into(),
                r.flat_minor.0.into(),
                opt_paise_sql(r.min_fee_minor),
                opt_paise_sql(r.max_fee_minor),
                ser_json(&r.tiers)?.into(),
                r.currency_code.as_str().into(),
                bool_sql(r.basis_include_tax),
                bool_sql(r.basis_include_shipping),
                r.promo_bearer.as_str().into(),
                i64::from(r.fee_gst_rate_bps).into(),
                bool_sql(r.is_active),
                r.created_at_ms.into(),
                r.updated_at_ms.into(),
            ],
        ))
    }

    pub async fn find_fee_entry_by_idem(
        store: &dyn SqlStore,
        idempotency_key: &str,
    ) -> Result<Option<PlatformFeeLedgerEntryDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_fee_ledger_entries WHERE idempotency_key = ? LIMIT 1",
                vec![idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(decode_fee_ledger_row).transpose()
    }

    pub async fn list_fee_entries_for_source(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        source_ref_type: &str,
        source_ref_id: &str,
    ) -> Result<Vec<PlatformFeeLedgerEntryDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_fee_ledger_entries
                 WHERE shop_id = ? AND source_ref_type = ? AND source_ref_id = ?
                 ORDER BY created_at_ms ASC LIMIT 100",
                vec![shop_id.into(), source_ref_type.into(), source_ref_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_fee_ledger_row).collect()
    }

    pub async fn list_pending_partner_entries(
        store: &dyn SqlStore,
        partner_id: &PlatformPartnerId,
        currency_code: CurrencyCode,
    ) -> Result<Vec<PlatformFeeLedgerEntryDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_fee_ledger_entries
                 WHERE partner_id = ? AND currency_code = ? AND status = 'PENDING' AND payout_batch_id IS NULL
                 ORDER BY created_at_ms ASC LIMIT 500",
                vec![partner_id.into(), currency_code.as_str().into()],
            )
            .await?;
        res.rows.iter().map(decode_fee_ledger_row).collect()
    }

    pub fn insert_fee_ledger_stmt(e: &PlatformFeeLedgerEntryDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_fee_ledger_entries (
                id, shop_id, partner_id, entry_kind, source_ref_type, source_ref_id,
                idempotency_key, currency_code, gross_minor, platform_fee_minor,
                partner_share_minor, fee_tax_minor, fx_rate_bps, payout_batch_id,
                status, created_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&e.id).into(),
                (&e.shop_id).into(),
                e.partner_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                e.entry_kind.as_str().into(),
                e.source_ref_type.as_str().into(),
                e.source_ref_id.as_str().into(),
                e.idempotency_key.as_str().into(),
                e.currency_code.as_str().into(),
                e.gross_minor.into(),
                e.platform_fee_minor.into(),
                e.partner_share_minor.into(),
                e.fee_tax_minor.into(),
                i64::from(e.fx_rate_bps).into(),
                e.payout_batch_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                e.status.as_str().into(),
                e.created_at_ms.into(),
            ],
        )
    }

    pub fn supersede_unbatched_order_fees_stmt(
        shop_id: &ShopId,
        source_ref_id: &str,
        entry_kind: &str,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_fee_ledger_entries
             SET status = 'SUPERSEDED'
             WHERE shop_id = ? AND source_ref_type = 'ORDER' AND source_ref_id = ?
             AND entry_kind = ? AND status = 'PENDING' AND payout_batch_id IS NULL",
            vec![shop_id.into(), source_ref_id.into(), entry_kind.into()],
        )
    }

    pub fn batch_pending_partner_entries_stmt(
        partner_id: &PlatformPartnerId,
        currency_code: CurrencyCode,
        batch_id: &PlatformPayoutBatchId,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_fee_ledger_entries
             SET payout_batch_id = ?, status = 'BATCHED'
             WHERE partner_id = ? AND currency_code = ? AND status = 'PENDING' AND payout_batch_id IS NULL",
            vec![
                batch_id.into(),
                partner_id.into(),
                currency_code.as_str().into(),
            ],
        )
    }

    pub fn update_batch_entries_status_stmt(
        batch_id: &PlatformPayoutBatchId,
        status: PlatformLedgerStatus,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_fee_ledger_entries SET status = ? WHERE payout_batch_id = ?",
            vec![status.as_str().into(), batch_id.into()],
        )
    }

    pub fn release_batch_entries_to_pending_stmt(batch_id: &PlatformPayoutBatchId) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_fee_ledger_entries
             SET status = 'PENDING', payout_batch_id = NULL
             WHERE payout_batch_id = ? AND status IN ('BATCHED', 'UNRESOLVED')",
            vec![batch_id.into()],
        )
    }

    pub async fn list_non_superseded_order_fee_entries(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &str,
    ) -> Result<Vec<PlatformFeeLedgerEntryDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_fee_ledger_entries
                 WHERE shop_id = ? AND source_ref_type = 'ORDER' AND source_ref_id = ?
                 AND entry_kind != 'FEE_REVERSAL' AND status != 'SUPERSEDED'
                 ORDER BY created_at_ms DESC LIMIT 20",
                vec![shop_id.into(), order_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_fee_ledger_row).collect()
    }
}
