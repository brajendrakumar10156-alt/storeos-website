//! D1/SQLite repository for prepaid usage wallets, immutable wallet entries, period counters & usage events.

use crate::decoders::{
    decode_usage_period_row, decode_wallet_entry_row, decode_wallet_row, PlatformUsagePeriodRow,
};
use crate::models_ops::{PlatformUsageWalletDto, PlatformWalletEntryDto};
use crate::repository::{opt_str_sql, ser_json};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{EngineError, ShopId, UlidId};
use storeos_mod_common::{row_i64, row_str};

pub struct UsageEventInsert<'a> {
    pub shop_id: &'a ShopId,
    pub idempotency_key: &'a str,
    pub resource_key: &'a str,
    pub period_key: &'a str,
    pub units: i64,
    pub charged_minor: i64,
    pub decision_json: &'a str,
    pub metadata: &'a Map<String, Value>,
    pub now_ms: i64,
}

pub struct PlatformWalletRepository;

impl PlatformWalletRepository {
    pub async fn get_wallet_by_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<PlatformUsageWalletDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_usage_wallets WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        row.as_ref().map(decode_wallet_row).transpose()
    }

    pub async fn find_wallet_entry_by_idem(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idempotency_key: &str,
    ) -> Result<Option<PlatformWalletEntryDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_wallet_entries WHERE shop_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(decode_wallet_entry_row).transpose()
    }

    pub fn insert_wallet_stmt(w: &PlatformUsageWalletDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_usage_wallets (
                id, shop_id, currency_code, balance_minor, reserved_minor,
                current_period_overage_minor, low_balance_threshold_minor, version, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&w.id).into(),
                (&w.shop_id).into(),
                w.currency_code.as_str().into(),
                w.balance_minor.0.into(),
                w.reserved_minor.0.into(),
                w.current_period_overage_minor.0.into(),
                w.low_balance_threshold_minor.0.into(),
                w.version.into(),
                w.updated_at_ms.into(),
            ],
        )
    }

    pub fn update_wallet_balances_stmt(
        w: &PlatformUsageWalletDto,
        expected_version: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_usage_wallets
             SET balance_minor = ?, reserved_minor = ?, current_period_overage_minor = ?,
                 low_balance_threshold_minor = ?, version = version + 1, updated_at_ms = ?
             WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                w.balance_minor.0.into(),
                w.reserved_minor.0.into(),
                w.current_period_overage_minor.0.into(),
                w.low_balance_threshold_minor.0.into(),
                w.updated_at_ms.into(),
                (&w.id).into(),
                (&w.shop_id).into(),
                expected_version.into(),
            ],
        )
    }

    pub fn insert_wallet_entry_stmt(e: &PlatformWalletEntryDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_wallet_entries (
                id, shop_id, wallet_id, entry_kind, idempotency_key, resource_key,
                units_delta, amount_minor, balance_after_minor, reference_id, note, created_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                e.id.as_str().into(),
                (&e.shop_id).into(),
                (&e.wallet_id).into(),
                e.entry_kind.as_str().into(),
                e.idempotency_key.as_str().into(),
                opt_str_sql(e.resource_key.as_deref()),
                e.units_delta.into(),
                e.amount_minor.into(),
                e.balance_after_minor.0.into(),
                opt_str_sql(e.reference_id.as_deref()),
                opt_str_sql(e.note.as_deref()),
                e.created_at_ms.into(),
            ],
        )
    }

    pub async fn find_usage_period(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        period_key: &str,
        resource_key: &str,
    ) -> Result<Option<PlatformUsagePeriodRow>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM tenant_usage_periods WHERE shop_id = ? AND period_key = ? AND resource_key = ? LIMIT 1",
                vec![shop_id.into(), period_key.into(), resource_key.into()],
            )
            .await?;
        row.as_ref().map(decode_usage_period_row).transpose()
    }

    pub fn upsert_usage_period_stmt(
        shop_id: &ShopId,
        period_key: &str,
        resource_key: &str,
        new_used_units: i64,
        new_billed_overage_units: i64,
        now_ms: i64,
    ) -> SqlStmt {
        let id = UlidId::new().as_str().to_string();
        SqlStmt::new(
            "INSERT INTO tenant_usage_periods (
                id, shop_id, period_key, resource_key, used_units, billed_overage_units, last_event_at_ms, version
            ) VALUES (?, ?, ?, ?, ?, ?, ?, 1)
            ON CONFLICT(shop_id, period_key, resource_key) DO UPDATE SET
                used_units = excluded.used_units,
                billed_overage_units = excluded.billed_overage_units,
                last_event_at_ms = excluded.last_event_at_ms,
                version = tenant_usage_periods.version + 1",
            vec![
                id.into(),
                shop_id.into(),
                period_key.into(),
                resource_key.into(),
                new_used_units.into(),
                new_billed_overage_units.into(),
                now_ms.into(),
            ],
        )
    }

    pub fn update_usage_period_occ_stmt(
        period_id: &str,
        shop_id: &ShopId,
        expected_version: i64,
        new_used_units: i64,
        new_billed_overage_units: i64,
        now_ms: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE tenant_usage_periods
             SET used_units = ?, billed_overage_units = ?, last_event_at_ms = ?, version = version + 1
             WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                new_used_units.into(),
                new_billed_overage_units.into(),
                now_ms.into(),
                period_id.into(),
                shop_id.into(),
                expected_version.into(),
            ],
        )
    }

    pub async fn list_usage_periods_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<(String, String, i64, i64)>, EngineError> {
        let res = store
            .query_all(
                "SELECT resource_key, period_key, used_units, billed_overage_units
                 FROM tenant_usage_periods WHERE shop_id = ? ORDER BY resource_key ASC LIMIT 200",
                vec![shop_id.into()],
            )
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for r in &res.rows {
            out.push((
                row_str(r, "resource_key")?,
                row_str(r, "period_key")?,
                row_i64(r, "used_units")?,
                row_i64(r, "billed_overage_units")?,
            ));
        }
        Ok(out)
    }

    pub async fn find_usage_event_by_idem(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idempotency_key: &str,
    ) -> Result<Option<String>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT decision FROM platform_usage_events WHERE shop_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(|r| row_str(r, "decision")).transpose()
    }

    pub fn insert_usage_event_stmt(ev: &UsageEventInsert<'_>) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_usage_events (
                id, shop_id, idempotency_key, resource_key, period_key, units, charged_minor, decision, metadata_json, created_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                UlidId::new().as_str().into(),
                ev.shop_id.into(),
                ev.idempotency_key.into(),
                ev.resource_key.into(),
                ev.period_key.into(),
                ev.units.into(),
                ev.charged_minor.into(),
                ev.decision_json.into(),
                ser_json(ev.metadata)?.into(),
                ev.now_ms.into(),
            ],
        ))
    }
}
