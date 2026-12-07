//! Shop-scoped D1/SQLite queries and atomic OCC SQL builders for `storeos-gift-card`.

use crate::decoders::{
    decode_batch_row, decode_design_row, decode_hold_row, decode_policy_row,
    decode_stored_card_row, decode_tx_row, default_policy, opt_str_sql,
    StoredGiftCardRecord,
};
use crate::errors::conflict_err;
use crate::models::{
    GiftCardBatchDto, GiftCardDesignDto, GiftCardDto, GiftCardHoldDto, GiftCardPolicyDto,
    GiftCardTxDto, GiftCardTxKind,
};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CartId, EngineError, GiftCardBatchId, GiftCardDesignId, GiftCardHoldId, GiftCardId,
    GiftCardTxId, OrderId, RequestContext, ReturnId, ShopId,
};
use storeos_mod_common::validators::normalize_limit_offset;
use storeos_mod_common::{commit_with_outbox, OutboxMutation};

pub struct GiftCardRepository;

impl GiftCardRepository {
    pub async fn get_or_default_policy(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        now_ms: i64,
    ) -> Result<GiftCardPolicyDto, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_card_policies WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        match row {
            Some(r) => decode_policy_row(&r),
            None => Ok(default_policy(shop_id.clone(), now_ms)),
        }
    }

    pub async fn find_design_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        design_id: &GiftCardDesignId,
    ) -> Result<Option<GiftCardDesignDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_card_designs WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), design_id.into()],
            )
            .await?;
        row.as_ref().map(decode_design_row).transpose()
    }

    pub async fn list_designs(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        active_only: bool,
    ) -> Result<Vec<GiftCardDesignDto>, EngineError> {
        let sql = if active_only {
            "SELECT * FROM gift_card_designs WHERE shop_id = ? AND deleted_at_ms IS NULL AND is_active = 1 ORDER BY created_at_ms DESC LIMIT 100"
        } else {
            "SELECT * FROM gift_card_designs WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC LIMIT 100"
        };
        let res = store.query_all(sql, vec![shop_id.into()]).await?;
        res.rows.iter().map(decode_design_row).collect()
    }

    pub(crate) async fn find_stored_card_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        card_id: &GiftCardId,
    ) -> Result<Option<StoredGiftCardRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_cards WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), card_id.into()],
            )
            .await?;
        row.as_ref().map(decode_stored_card_row).transpose()
    }

    pub(crate) async fn find_stored_card_by_code_hmac(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        code_hmac: &str,
    ) -> Result<Option<StoredGiftCardRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_cards WHERE shop_id = ? AND code_hmac = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), code_hmac.into()],
            )
            .await?;
        row.as_ref().map(decode_stored_card_row).transpose()
    }

    pub async fn find_card_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        card_id: &GiftCardId,
    ) -> Result<Option<GiftCardDto>, EngineError> {
        Ok(Self::find_stored_card_by_id(store, shop_id, card_id)
            .await?
            .map(|r| r.dto))
    }

    pub async fn list_cards(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<GiftCardDto>, EngineError> {
        let (_, lim, off) = normalize_limit_offset(
            Some(u32::try_from(limit.clamp(1, 100)).unwrap_or(50)),
            u64::try_from(offset.max(0)).unwrap_or(0),
            100,
        )?;
        let res = store
            .query_all(
                "SELECT * FROM gift_cards WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC LIMIT ? OFFSET ?",
                vec![shop_id.into(), lim.into(), off.into()],
            )
            .await?;
        res.rows
            .iter()
            .map(|r| decode_stored_card_row(r).map(|s| s.dto))
            .collect()
    }

    pub async fn list_cards_by_order(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
    ) -> Result<Vec<GiftCardDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM gift_cards WHERE shop_id = ? AND purchased_order_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 100",
                vec![shop_id.into(), order_id.into()],
            )
            .await?;
        res.rows
            .iter()
            .map(|r| decode_stored_card_row(r).map(|s| s.dto))
            .collect()
    }

    pub(crate) async fn commit_gc_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        stmts: Vec<SqlStmt>,
        mutation: OutboxMutation,
        now_ms: i64,
        conflict_msg: &str,
    ) -> Result<Vec<SqlQueryResult>, EngineError> {
        let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await;
        match res {
            Ok(rows) => {
                if rows.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
                    return Err(conflict_err(conflict_msg));
                }
                Ok(rows)
            }
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("NOT NULL constraint failed")
                    || msg.contains("constraint failed")
                    || msg.contains("Conflict")
                {
                    Err(conflict_err(conflict_msg))
                } else {
                    Err(err)
                }
            }
        }
    }

    pub(crate) async fn list_due_scheduled_stored(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        now_ms: i64,
        limit: i64,
    ) -> Result<Vec<StoredGiftCardRecord>, EngineError> {
        let (_, lim, _) = normalize_limit_offset(
            Some(u32::try_from(limit.clamp(1, 50)).unwrap_or(50)),
            0,
            50,
        )?;
        let res = store
            .query_all(
                "SELECT * FROM gift_cards
                 WHERE shop_id = ? AND deleted_at_ms IS NULL
                   AND delivery_status = 'PENDING_SCHEDULE'
                   AND deliver_at_ms IS NOT NULL AND deliver_at_ms <= ?
                   AND status IN ('ACTIVE', 'PARTIALLY_REDEEMED')
                 ORDER BY deliver_at_ms ASC LIMIT ?",
                vec![shop_id.into(), now_ms.into(), lim.into()],
            )
            .await?;
        res.rows.iter().map(decode_stored_card_row).collect()
    }

    pub async fn find_batch_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        batch_id: &GiftCardBatchId,
    ) -> Result<Option<GiftCardBatchDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_card_batches WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), batch_id.into()],
            )
            .await?;
        row.as_ref().map(decode_batch_row).transpose()
    }

    pub async fn find_hold_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        hold_id: &GiftCardHoldId,
    ) -> Result<Option<GiftCardHoldDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_card_holds WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), hold_id.into()],
            )
            .await?;
        row.as_ref().map(decode_hold_row).transpose()
    }

    pub async fn find_hold_by_idem(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idem_key: &str,
    ) -> Result<Option<GiftCardHoldDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_card_holds WHERE shop_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), idem_key.into()],
            )
            .await?;
        row.as_ref().map(decode_hold_row).transpose()
    }

    pub async fn list_expired_active_holds(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        card_id: Option<&GiftCardId>,
        now_ms: i64,
        limit: i64,
    ) -> Result<Vec<GiftCardHoldDto>, EngineError> {
        let (_, lim, _) = normalize_limit_offset(
            Some(u32::try_from(limit.clamp(1, 100)).unwrap_or(50)),
            0,
            100,
        )?;
        let mut params: Vec<SqlValue> = vec![shop_id.into()];
        let card_filter = if let Some(cid) = card_id {
            params.push(cid.into());
            " AND gift_card_id = ?"
        } else {
            ""
        };
        params.push(now_ms.into());
        params.push(lim.into());
        let sql = format!(
            "SELECT * FROM gift_card_holds
             WHERE shop_id = ?{card_filter} AND status = 'ACTIVE' AND expires_at_ms <= ?
             ORDER BY expires_at_ms ASC LIMIT ?"
        );
        let res = store.query_all(&sql, params).await?;
        res.rows.iter().map(decode_hold_row).collect()
    }

    pub async fn list_transactions_for_card(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        card_id: &GiftCardId,
        limit: i64,
    ) -> Result<Vec<GiftCardTxDto>, EngineError> {
        let (_, lim, _) = normalize_limit_offset(
            Some(u32::try_from(limit.clamp(1, 100)).unwrap_or(50)),
            0,
            100,
        )?;
        let res = store
            .query_all(
                "SELECT * FROM gift_card_transactions WHERE shop_id = ? AND gift_card_id = ? ORDER BY created_at_ms DESC LIMIT ?",
                vec![shop_id.into(), card_id.into(), lim.into()],
            )
            .await?;
        res.rows.iter().map(decode_tx_row).collect()
    }

    pub async fn find_tx_by_idem(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        card_id: &GiftCardId,
        idem_key: &str,
    ) -> Result<Option<GiftCardTxDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gift_card_transactions WHERE shop_id = ? AND gift_card_id = ? AND idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), card_id.into(), idem_key.into()],
            )
            .await?;
        row.as_ref().map(decode_tx_row).transpose()
    }

    pub(crate) fn build_occ_abort_guard() -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO gift_card_holds (
                id, shop_id, gift_card_id, cart_id, currency_code,
                held_amount_minor, expires_at_ms, created_at_ms, updated_at_ms
             ) SELECT NULL, NULL, '', '', '', 0, 0, 0, 0 WHERE changes() = 0",
            Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_tx_insert_stmt(
        shop_id: &ShopId,
        card_id: &GiftCardId,
        hold_id: Option<&GiftCardHoldId>,
        tx_kind: GiftCardTxKind,
        amount_delta_minor: i64,
        held_delta_minor: i64,
        balance_after_minor: i64,
        held_after_minor: i64,
        order_id: Option<&OrderId>,
        return_id: Option<&ReturnId>,
        cart_id: Option<&CartId>,
        reference_id: Option<&str>,
        actor_label: &str,
        reason: Option<&str>,
        metadata: &Map<String, Value>,
        idempotency_key: Option<&str>,
        now_ms: i64,
    ) -> SqlStmt {
        let tx_id = GiftCardTxId::new();
        let meta_json = Value::Object(metadata.clone()).to_string();
        SqlStmt::new(
            "INSERT INTO gift_card_transactions (
                id, shop_id, gift_card_id, hold_id, tx_kind, amount_delta_minor, held_delta_minor,
                balance_after_minor, held_after_minor, order_id, return_id, cart_id, reference_id,
                actor_label, reason, metadata_json, idempotency_key, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&tx_id).into(),
                shop_id.into(),
                card_id.into(),
                opt_str_sql(hold_id.map(|v| v.as_str())),
                tx_kind.to_string().into(),
                amount_delta_minor.into(),
                held_delta_minor.into(),
                balance_after_minor.into(),
                held_after_minor.into(),
                opt_str_sql(order_id.map(|v| v.as_str())),
                opt_str_sql(return_id.map(|v| v.as_str())),
                opt_str_sql(cart_id.map(|v| v.as_str())),
                opt_str_sql(reference_id),
                actor_label.to_string().into(),
                opt_str_sql(reason),
                meta_json.into(),
                opt_str_sql(idempotency_key),
                now_ms.into(),
            ],
        )
    }
}
