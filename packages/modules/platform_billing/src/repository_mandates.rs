//! D1/SQLite repository for vaulted SaaS e-mandates (`UPI_AUTOPAY`, `CARD_SI`, `ENACH`).

use crate::decoders::{decode_mandate_row, decode_mandate_sealed_secrets};
use crate::models::PlatformMandateDto;
use crate::repository::{opt_i64_sql, opt_str_sql, ser_json};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{EngineError, PlatformMandateId, ShopId};

pub struct PlatformMandateRepository;

impl PlatformMandateRepository {
    pub async fn find_mandate_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        mandate_id: &PlatformMandateId,
    ) -> Result<Option<PlatformMandateDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_mandates WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), mandate_id.into()],
            )
            .await?;
        row.as_ref().map(decode_mandate_row).transpose()
    }

    pub async fn find_mandate_with_sealed_secrets(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        mandate_id: &PlatformMandateId,
    ) -> Result<Option<(PlatformMandateDto, Option<String>, Option<String>)>, EngineError> {
        let Some(row) = store
            .query_one_opt(
                "SELECT * FROM platform_mandates WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), mandate_id.into()],
            )
            .await?
        else {
            return Ok(None);
        };
        let dto = decode_mandate_row(&row)?;
        let (tok, cust) = decode_mandate_sealed_secrets(&row);
        Ok(Some((dto, tok, cust)))
    }

    pub async fn find_mandate_by_ref_hmac(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        provider_id: &str,
        ref_hmac: &str,
    ) -> Result<Option<PlatformMandateDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_mandates WHERE shop_id = ? AND provider_id = ? AND provider_mandate_ref_hmac = ? LIMIT 1",
                vec![shop_id.into(), provider_id.into(), ref_hmac.into()],
            )
            .await?;
        row.as_ref().map(decode_mandate_row).transpose()
    }

    pub async fn find_latest_mandate_by_ref_hmac(
        store: &dyn SqlStore,
        provider_id: &str,
        ref_hmac: &str,
    ) -> Result<Option<PlatformMandateDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_mandates WHERE provider_id = ? AND provider_mandate_ref_hmac = ? LIMIT 1",
                vec![provider_id.into(), ref_hmac.into()],
            )
            .await?;
        row.as_ref().map(decode_mandate_row).transpose()
    }

    pub async fn list_mandates_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<PlatformMandateDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_mandates WHERE shop_id = ? ORDER BY created_at_ms DESC LIMIT 50",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_mandate_row).collect()
    }

    pub fn insert_mandate_stmt(
        m: &PlatformMandateDto,
        ref_hmac: Option<&str>,
        token_sealed: Option<&str>,
        customer_sealed: Option<&str>,
    ) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_mandates (
                id, shop_id, provider_id, mandate_kind, status,
                provider_mandate_ref_hmac, provider_mandate_token_sealed, provider_customer_id_sealed,
                masked_instrument, currency_code, max_amount_minor, total_debited_minor,
                debit_count, starts_at_ms, valid_until_ms, customer_accepted_at_ms,
                revoked_at_ms, revoke_reason, metadata_json, version, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&m.id).into(),
                (&m.shop_id).into(),
                m.provider_id.as_str().into(),
                m.mandate_kind.as_str().into(),
                m.status.as_str().into(),
                opt_str_sql(ref_hmac),
                opt_str_sql(token_sealed),
                opt_str_sql(customer_sealed),
                m.masked_instrument.as_str().into(),
                m.currency_code.as_str().into(),
                m.max_amount_minor.0.into(),
                m.total_debited_minor.0.into(),
                i64::from(m.debit_count).into(),
                m.starts_at_ms.into(),
                opt_i64_sql(m.valid_until_ms),
                opt_i64_sql(m.customer_accepted_at_ms),
                opt_i64_sql(m.revoked_at_ms),
                opt_str_sql(m.revoke_reason.as_deref()),
                ser_json(&m.metadata)?.into(),
                m.version.into(),
                m.created_at_ms.into(),
                m.updated_at_ms.into(),
            ],
        ))
    }

    pub fn update_mandate_stmt(m: &PlatformMandateDto, expected_version: i64) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_mandates SET
                status = ?, max_amount_minor = ?, total_debited_minor = ?, debit_count = ?,
                valid_until_ms = ?, customer_accepted_at_ms = ?, revoked_at_ms = ?, revoke_reason = ?,
                version = version + 1, updated_at_ms = ?
            WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                m.status.as_str().into(),
                m.max_amount_minor.0.into(),
                m.total_debited_minor.0.into(),
                i64::from(m.debit_count).into(),
                opt_i64_sql(m.valid_until_ms),
                opt_i64_sql(m.customer_accepted_at_ms),
                opt_i64_sql(m.revoked_at_ms),
                opt_str_sql(m.revoke_reason.as_deref()),
                m.updated_at_ms.into(),
                (&m.id).into(),
                (&m.shop_id).into(),
                expected_version.into(),
            ],
        )
    }
}
