//! Loyalty lots, holds, transactions, and statement builders on `LoyaltyRepository` (`storeos-loyalty`).

use crate::decoders::{decode_hold_row, decode_lot_row, decode_tx_row, opt_i64_sql, opt_str_sql};
use crate::models::{
    LoyaltyHoldDto, LoyaltyLotSourceType, LoyaltyPointsLotDto, LoyaltyTxDto, LoyaltyTxKind,
};
use crate::repository::LoyaltyRepository;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    EngineError, LoyaltyAccountId, LoyaltyHoldId, LoyaltyLotId, LoyaltyProgramId, LoyaltyTxId,
    ShopId,
};
use storeos_mod_common::rows::{row_i64, row_str};
use storeos_mod_common::validators::normalize_limit_offset;

impl LoyaltyRepository {
    pub async fn sum_rolling_spend(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
        since_ms: Option<i64>,
    ) -> Result<i64, EngineError> {
        let row = if let Some(since) = since_ms {
            store
                .query_one_opt(
                    "SELECT COALESCE(SUM(amount_minor), 0) AS total_spend
                     FROM loyalty_spend_events
                     WHERE shop_id = ? AND account_id = ? AND occurred_at_ms >= ?",
                    vec![shop_id.into(), account_id.into(), since.into()],
                )
                .await?
        } else {
            store
                .query_one_opt(
                    "SELECT COALESCE(SUM(amount_minor), 0) AS total_spend
                     FROM loyalty_spend_events
                     WHERE shop_id = ? AND account_id = ?",
                    vec![shop_id.into(), account_id.into()],
                )
                .await?
        };
        Ok(row
            .as_ref()
            .and_then(|r| row_i64(r, "total_spend").ok())
            .unwrap_or(0)
            .max(0))
    }

    pub async fn find_used_once_rule_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
    ) -> Result<Vec<String>, EngineError> {
        let res = store
            .query_all(
                "SELECT DISTINCT reference_id FROM loyalty_transactions
                 WHERE shop_id = ? AND account_id = ? AND tx_kind = 'EARN' AND reference_type = 'LOYALTY_RULE'
                   AND reference_id IS NOT NULL
                 LIMIT 100",
                vec![shop_id.into(), account_id.into()],
            )
            .await?;
        res.rows.iter().map(|r| row_str(r, "reference_id")).collect()
    }

    pub async fn list_fifo_unexpired_lots(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
        now_ms: i64,
    ) -> Result<Vec<LoyaltyPointsLotDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM loyalty_points_lots
                 WHERE shop_id = ? AND account_id = ? AND points_remaining > 0
                   AND (expires_at_ms IS NULL OR expires_at_ms > ?)
                 ORDER BY COALESCE(expires_at_ms, 9223372036854775807) ASC, created_at_ms ASC, id ASC
                 LIMIT 100",
                vec![shop_id.into(), account_id.into(), now_ms.into()],
            )
            .await?;
        res.rows.iter().map(decode_lot_row).collect()
    }

    pub async fn sum_unexpired_points(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(SUM(points_remaining), 0) AS total_unexpired
                 FROM loyalty_points_lots
                 WHERE shop_id = ? AND account_id = ? AND points_remaining > 0
                   AND (expires_at_ms IS NULL OR expires_at_ms > ?)",
                vec![shop_id.into(), account_id.into(), now_ms.into()],
            )
            .await?;
        Ok(row
            .as_ref()
            .and_then(|r| row_i64(r, "total_unexpired").ok())
            .unwrap_or(0)
            .max(0))
    }

    pub async fn list_expired_lots_for_account(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: Option<&LoyaltyAccountId>,
        now_ms: i64,
        limit: i64,
    ) -> Result<Vec<LoyaltyPointsLotDto>, EngineError> {
        let (_, lim, _) = normalize_limit_offset(
            Some(u32::try_from(limit.clamp(1, 50)).unwrap_or(25)),
            0,
            25,
        )?;
        let res = if let Some(aid) = account_id {
            store
                .query_all(
                    "SELECT * FROM loyalty_points_lots
                     WHERE shop_id = ? AND account_id = ? AND points_remaining > 0
                       AND expires_at_ms IS NOT NULL AND expires_at_ms <= ?
                     ORDER BY expires_at_ms ASC LIMIT ?",
                    vec![shop_id.into(), aid.into(), now_ms.into(), lim.into()],
                )
                .await?
        } else {
            store
                .query_all(
                    "SELECT * FROM loyalty_points_lots
                     WHERE shop_id = ? AND points_remaining > 0
                       AND expires_at_ms IS NOT NULL AND expires_at_ms <= ?
                     ORDER BY expires_at_ms ASC LIMIT ?",
                    vec![shop_id.into(), now_ms.into(), lim.into()],
                )
                .await?
        };
        res.rows.iter().map(decode_lot_row).collect()
    }

    pub async fn list_lots_by_source(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
        source_type: LoyaltyLotSourceType,
        source_id: &str,
    ) -> Result<Vec<LoyaltyPointsLotDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM loyalty_points_lots
                 WHERE shop_id = ? AND account_id = ? AND source_type = ? AND source_id = ?
                 ORDER BY created_at_ms ASC LIMIT 100",
                vec![
                    shop_id.into(),
                    account_id.into(),
                    source_type.to_string().into(),
                    source_id.into(),
                ],
            )
            .await?;
        res.rows.iter().map(decode_lot_row).collect()
    }

    pub async fn find_hold_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        hold_id: &LoyaltyHoldId,
    ) -> Result<Option<LoyaltyHoldDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_holds WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), hold_id.into()],
            )
            .await?;
        row.as_ref().map(decode_hold_row).transpose()
    }

    pub async fn find_hold_by_idem(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idem_key: &str,
    ) -> Result<Option<LoyaltyHoldDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_holds WHERE shop_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), idem_key.into()],
            )
            .await?;
        row.as_ref().map(decode_hold_row).transpose()
    }

    pub async fn list_expired_holds(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: Option<&LoyaltyAccountId>,
        now_ms: i64,
        limit: i64,
    ) -> Result<Vec<LoyaltyHoldDto>, EngineError> {
        let (_, lim, _) = normalize_limit_offset(
            Some(u32::try_from(limit.clamp(1, 50)).unwrap_or(25)),
            0,
            25,
        )?;
        let res = if let Some(aid) = account_id {
            store
                .query_all(
                    "SELECT * FROM loyalty_holds
                     WHERE shop_id = ? AND account_id = ? AND status = 'HELD' AND expires_at_ms <= ?
                     ORDER BY expires_at_ms ASC LIMIT ?",
                    vec![shop_id.into(), aid.into(), now_ms.into(), lim.into()],
                )
                .await?
        } else {
            store
                .query_all(
                    "SELECT * FROM loyalty_holds
                     WHERE shop_id = ? AND status = 'HELD' AND expires_at_ms <= ?
                     ORDER BY expires_at_ms ASC LIMIT ?",
                    vec![shop_id.into(), now_ms.into(), lim.into()],
                )
                .await?
        };
        res.rows.iter().map(decode_hold_row).collect()
    }

    pub async fn find_tx_by_idem(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
        idem_key: &str,
    ) -> Result<Option<LoyaltyTxDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_transactions WHERE shop_id = ? AND account_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), account_id.into(), idem_key.into()],
            )
            .await?;
        row.as_ref().map(decode_tx_row).transpose()
    }

    pub async fn list_transactions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
        limit: i64,
    ) -> Result<Vec<LoyaltyTxDto>, EngineError> {
        let (_, lim, _) = normalize_limit_offset(
            Some(u32::try_from(limit.clamp(1, 100)).unwrap_or(50)),
            0,
            50,
        )?;
        let res = store
            .query_all(
                "SELECT * FROM loyalty_transactions
                 WHERE shop_id = ? AND account_id = ?
                 ORDER BY created_at_ms DESC LIMIT ?",
                vec![shop_id.into(), account_id.into(), lim.into()],
            )
            .await?;
        res.rows.iter().map(decode_tx_row).collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_lot_insert_stmt(
        shop_id: &ShopId,
        lot_id: &LoyaltyLotId,
        account_id: &LoyaltyAccountId,
        program_id: &LoyaltyProgramId,
        source_type: LoyaltyLotSourceType,
        source_id: Option<&str>,
        points: i64,
        expires_at_ms: Option<i64>,
        now_ms: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO loyalty_points_lots (
                id, shop_id, account_id, program_id, source_type, source_id,
                points_issued, points_remaining, expires_at_ms, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                lot_id.into(),
                shop_id.into(),
                account_id.into(),
                program_id.into(),
                source_type.to_string().into(),
                opt_str_sql(source_id),
                points.into(),
                points.into(),
                opt_i64_sql(expires_at_ms),
                now_ms.into(),
            ],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_tx_insert_stmt(
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
        idem_key: Option<&str>,
        tx_kind: LoyaltyTxKind,
        points_delta: i64,
        balance_after: i64,
        debt_after: i64,
        lot_id: Option<&LoyaltyLotId>,
        hold_id: Option<&LoyaltyHoldId>,
        reference_type: Option<&str>,
        reference_id: Option<&str>,
        note: Option<&str>,
        now_ms: i64,
    ) -> SqlStmt {
        let tx_id = LoyaltyTxId::new();
        SqlStmt::new(
            "INSERT INTO loyalty_transactions (
                id, shop_id, account_id, idempotency_key, tx_kind, points_delta,
                balance_after, debt_after, lot_id, hold_id, reference_type, reference_id,
                note, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&tx_id).into(),
                shop_id.into(),
                account_id.into(),
                opt_str_sql(idem_key),
                tx_kind.to_string().into(),
                points_delta.into(),
                balance_after.into(),
                debt_after.into(),
                opt_str_sql(lot_id.map(|v| v.as_str())),
                opt_str_sql(hold_id.map(|v| v.as_str())),
                opt_str_sql(reference_type),
                opt_str_sql(reference_id),
                opt_str_sql(note),
                now_ms.into(),
            ],
        )
    }
}
