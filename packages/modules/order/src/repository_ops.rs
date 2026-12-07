//! D1/SQLite repository (Part 2: locks, Admin policies, zero-PII RTO hashes & analytics,
//! `order_changes`, `returns`, `claims`, `exchanges`, transfers, and timeline) (`storeos-order`).

use crate::decoders_ops::{
    decode_order_change_action_row, decode_order_change_row, decode_store_order_policy_row,
    decode_transfer_request_row,
};
use crate::errors::conflict_err;
use crate::models_ops::{
    OrderChangeDto, OrderTransferRequestDto, RtoAnalyticsSummaryDto, StoreOrderPolicyDto,
};
use serde_json::{Map, Value};
use storeos_cart::decoders::{opt_i64_sql, opt_str_sql};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    EngineError, OrderChangeId, OrderId, OrderTimelineEventId, OrderTransferRequestId, ShopId,
    UlidId,
};
use storeos_mod_common::{row_i64, row_opt_str};

pub struct OrderOpsRepository;

impl OrderOpsRepository {
    /// Distributed DB mutual exclusion lock: purges expired lock before inserting owner row.
    pub async fn acquire_order_lock(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        let owner = UlidId::new().to_string();
        let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
        let stmts = vec![
            SqlStmt::new(
                "DELETE FROM order_locks WHERE shop_id = ? AND order_id = ? AND expires_at_ms <= ?",
                vec![shop_id.into(), order_id.into(), now_ms.into()],
            ),
            SqlStmt::new(
                "INSERT OR IGNORE INTO order_locks (order_id, shop_id, owner_token, expires_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?)",
                vec![
                    order_id.into(),
                    shop_id.into(),
                    owner.clone().into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                ],
            ),
        ];
        let _ = store.exec_batch_atomic(stmts).await?;
        let row = store
            .query_one_opt(
                "SELECT owner_token FROM order_locks WHERE shop_id = ? AND order_id = ? LIMIT 1",
                vec![shop_id.into(), order_id.into()],
            )
            .await?;
        let cur_owner = row.as_ref().and_then(|r| row_opt_str(r, "owner_token"));
        if cur_owner.as_deref() != Some(owner.as_str()) {
            return Err(conflict_err(format!(
                "Order '{order_id}' is currently locked by another concurrent workflow"
            )));
        }
        Ok(owner)
    }

    pub async fn release_order_lock(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
        owner_token: &str,
    ) -> Result<(), EngineError> {
        let _ = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "DELETE FROM order_locks WHERE shop_id = ? AND order_id = ? AND owner_token = ?",
                vec![shop_id.into(), order_id.into(), owner_token.into()],
            )])
            .await?;
        Ok(())
    }

    pub async fn get_store_policy(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        now_ms: i64,
    ) -> Result<StoreOrderPolicyDto, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT shop_id, order_change_lock_mode, cancel_mode, cancel_window_mins, require_login_for_checkout, allow_guest_cancel, guest_lookup_expiry_days, auto_expire_unconfirmed_mins, return_enabled, refund_enabled, exchange_enabled, return_window_days, require_unboxing_video, require_open_box_otp_above_minor, require_qc_before_refund, require_pack_photo, cod_refund_mode, remorse_restocking_fee_minor, exchange_bonus_bps, max_returns_per_customer_30d, rto_shield_enabled, rto_cod_otp_threshold, rto_hide_cod_threshold, rto_cod_surcharge_minor, allow_multiple_po, updated_at_ms
                 FROM store_order_policies WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        match row {
            Some(r) => decode_store_order_policy_row(&r),
            None => Ok(StoreOrderPolicyDto::default_for_shop(shop_id.clone(), now_ms)),
        }
    }

    pub fn build_policy_upsert_stmt(p: &StoreOrderPolicyDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO store_order_policies (
                shop_id, order_change_lock_mode, cancel_mode, cancel_window_mins,
                require_login_for_checkout, allow_guest_cancel, guest_lookup_expiry_days,
                auto_expire_unconfirmed_mins, return_enabled, refund_enabled, exchange_enabled,
                return_window_days, require_unboxing_video, require_open_box_otp_above_minor,
                require_qc_before_refund, require_pack_photo, cod_refund_mode,
                remorse_restocking_fee_minor, exchange_bonus_bps, max_returns_per_customer_30d,
                rto_shield_enabled, rto_cod_otp_threshold, rto_hide_cod_threshold,
                rto_cod_surcharge_minor, allow_multiple_po, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(shop_id) DO UPDATE SET
                order_change_lock_mode = excluded.order_change_lock_mode,
                cancel_mode = excluded.cancel_mode,
                cancel_window_mins = excluded.cancel_window_mins,
                require_login_for_checkout = excluded.require_login_for_checkout,
                allow_guest_cancel = excluded.allow_guest_cancel,
                guest_lookup_expiry_days = excluded.guest_lookup_expiry_days,
                auto_expire_unconfirmed_mins = excluded.auto_expire_unconfirmed_mins,
                return_enabled = excluded.return_enabled,
                refund_enabled = excluded.refund_enabled,
                exchange_enabled = excluded.exchange_enabled,
                return_window_days = excluded.return_window_days,
                require_unboxing_video = excluded.require_unboxing_video,
                require_open_box_otp_above_minor = excluded.require_open_box_otp_above_minor,
                require_qc_before_refund = excluded.require_qc_before_refund,
                require_pack_photo = excluded.require_pack_photo,
                cod_refund_mode = excluded.cod_refund_mode,
                remorse_restocking_fee_minor = excluded.remorse_restocking_fee_minor,
                exchange_bonus_bps = excluded.exchange_bonus_bps,
                max_returns_per_customer_30d = excluded.max_returns_per_customer_30d,
                rto_shield_enabled = excluded.rto_shield_enabled,
                rto_cod_otp_threshold = excluded.rto_cod_otp_threshold,
                rto_hide_cod_threshold = excluded.rto_hide_cod_threshold,
                rto_cod_surcharge_minor = excluded.rto_cod_surcharge_minor,
                allow_multiple_po = excluded.allow_multiple_po,
                updated_at_ms = excluded.updated_at_ms",
            vec![
                (&p.shop_id).into(),
                p.order_change_lock_mode.to_string().into(),
                p.cancel_mode.to_string().into(),
                p.cancel_window_mins.into(),
                p.require_login_for_checkout.into(),
                p.allow_guest_cancel.into(),
                p.guest_lookup_expiry_days.into(),
                opt_i64_sql(p.auto_expire_unconfirmed_mins),
                p.return_enabled.into(),
                p.refund_enabled.into(),
                p.exchange_enabled.into(),
                p.return_window_days.into(),
                p.require_unboxing_video.into(),
                opt_i64_sql(p.require_open_box_otp_above_minor),
                p.require_qc_before_refund.into(),
                p.require_pack_photo.into(),
                p.cod_refund_mode.to_string().into(),
                p.remorse_restocking_fee_minor.into(),
                p.exchange_bonus_bps.into(),
                p.max_returns_per_customer_30d.into(),
                p.rto_shield_enabled.into(),
                p.rto_cod_otp_threshold.into(),
                p.rto_hide_cod_threshold.into(),
                p.rto_cod_surcharge_minor.into(),
                p.allow_multiple_po.into(),
                p.updated_at_ms.into(),
            ],
        )
    }

    pub async fn lookup_customer_rto_hash_count(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        phone_sha256: &str,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT rto_count FROM customer_rto_hashes WHERE shop_id = ? AND phone_sha256 = ? LIMIT 1",
                vec![shop_id.into(), phone_sha256.into()],
            )
            .await?;
        Ok(row.as_ref().and_then(|r| row_i64(r, "rto_count").ok()).unwrap_or(0))
    }

    pub fn build_increment_rto_hash_stmt(
        shop_id: &ShopId,
        phone_sha256: &str,
        order_id: &OrderId,
        now_ms: i64,
    ) -> SqlStmt {
        let id = UlidId::new();
        SqlStmt::new(
            "INSERT INTO customer_rto_hashes (id, shop_id, phone_sha256, rto_count, last_order_id, updated_at_ms)
             VALUES (?, ?, ?, 1, ?, ?)
             ON CONFLICT(shop_id, phone_sha256) DO UPDATE SET
               rto_count = customer_rto_hashes.rto_count + 1,
               last_order_id = excluded.last_order_id,
               updated_at_ms = excluded.updated_at_ms",
            vec![
                id.as_str().into(),
                shop_id.into(),
                phone_sha256.into(),
                order_id.into(),
                now_ms.into(),
            ],
        )
    }

    pub async fn analytics_rto_summary(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        high_risk_threshold: i64,
        from_ms: Option<i64>,
        to_ms: Option<i64>,
    ) -> Result<RtoAnalyticsSummaryDto, EngineError> {
        let mut where_sql = String::from("WHERE shop_id = ? AND is_draft = 0 AND deleted_at_ms IS NULL");
        let mut params: Vec<SqlValue> = vec![high_risk_threshold.into(), shop_id.into()];
        if let Some(f) = from_ms {
            where_sql.push_str(" AND created_at_ms >= ?");
            params.push(f.into());
        }
        if let Some(t) = to_ms {
            where_sql.push_str(" AND created_at_ms <= ?");
            params.push(t.into());
        }
        let sql = format!(
            "SELECT
                COUNT(1) AS total_orders,
                COALESCE(SUM(CASE WHEN payment_mode = 'PREPAID' THEN 1 ELSE 0 END), 0) AS prepaid_orders,
                COALESCE(SUM(CASE WHEN payment_mode = 'COD' THEN 1 ELSE 0 END), 0) AS cod_orders,
                COALESCE(SUM(CASE WHEN payment_mode = 'ADVANCE_COD' THEN 1 ELSE 0 END), 0) AS advance_cod_orders,
                COALESCE(SUM(CASE WHEN rto_risk_score >= ? THEN 1 ELSE 0 END), 0) AS high_risk_orders,
                COALESCE(SUM(CASE WHEN status IN ('RTO_INITIATED', 'RTO_DELIVERED') THEN 1 ELSE 0 END), 0) AS rto_orders,
                COALESCE(CAST(AVG(rto_risk_score) AS INTEGER), 0) AS avg_rto_score
             FROM orders {where_sql}"
        );
        let row = store.query_one_opt(&sql, params).await?;
        let Some(r) = row else {
            return Ok(RtoAnalyticsSummaryDto::default());
        };
        Ok(RtoAnalyticsSummaryDto {
            total_orders: row_i64(&r, "total_orders").unwrap_or(0),
            prepaid_orders: row_i64(&r, "prepaid_orders").unwrap_or(0),
            cod_orders: row_i64(&r, "cod_orders").unwrap_or(0),
            advance_cod_orders: row_i64(&r, "advance_cod_orders").unwrap_or(0),
            high_risk_orders: row_i64(&r, "high_risk_orders").unwrap_or(0),
            rto_orders: row_i64(&r, "rto_orders").unwrap_or(0),
            avg_rto_score: row_i64(&r, "avg_rto_score").unwrap_or(0),
        })
    }

    pub async fn count_active_changes(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
        only_structural_edits: bool,
    ) -> Result<i64, EngineError> {
        let sql = if only_structural_edits {
            "SELECT COUNT(1) AS cnt FROM order_changes
             WHERE shop_id = ? AND order_id = ? AND change_type = 'EDIT' AND status IN ('PENDING', 'REQUESTED') AND deleted_at_ms IS NULL"
        } else {
            "SELECT COUNT(1) AS cnt FROM order_changes
             WHERE shop_id = ? AND order_id = ? AND status IN ('PENDING', 'REQUESTED') AND deleted_at_ms IS NULL"
        };
        let row = store
            .query_one_opt(sql, vec![shop_id.into(), order_id.into()])
            .await?;
        Ok(row.as_ref().and_then(|r| row_i64(r, "cnt").ok()).unwrap_or(0))
    }

    pub async fn find_order_change(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        change_id: &OrderChangeId,
    ) -> Result<Option<OrderChangeDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, return_id, claim_id, exchange_id, version, change_type, description, status, internal_note, created_by, requested_by, requested_at_ms, confirmed_by, confirmed_at_ms, declined_by, declined_reason, declined_at_ms, canceled_by, canceled_at_ms, carry_over_promotions, no_notification, metadata_json, created_at_ms, updated_at_ms
                 FROM order_changes WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), change_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let mut dto = decode_order_change_row(&r)?;
        let act_rows = store
            .query_all(
                "SELECT id, shop_id, order_id, order_change_id, return_id, claim_id, exchange_id, ordering, version, action, reference, reference_id, amount_minor, internal_note, details_json, applied, created_at_ms
                 FROM order_change_actions WHERE shop_id = ? AND order_change_id = ? AND deleted_at_ms IS NULL ORDER BY ordering ASC",
                vec![shop_id.into(), change_id.into()],
            )
            .await?;
        for ar in &act_rows.rows {
            dto.actions.push(decode_order_change_action_row(ar)?);
        }
        Ok(Some(dto))
    }

    pub async fn find_latest_confirmed_change(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
        version: i64,
    ) -> Result<Option<OrderChangeDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id FROM order_changes WHERE shop_id = ? AND order_id = ? AND version = ? AND status = 'CONFIRMED' AND deleted_at_ms IS NULL ORDER BY confirmed_at_ms DESC LIMIT 1",
                vec![shop_id.into(), order_id.into(), version.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let cid: OrderChangeId = storeos_mod_common::row_typed_id(&r, "id")?;
        Self::find_order_change(store, shop_id, &cid).await
    }

    pub async fn find_transfer_request(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        transfer_id: &OrderTransferRequestId,
    ) -> Result<Option<(OrderTransferRequestDto, Option<String>)>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, from_customer_id, to_customer_id, transfer_token_sha256, status, requested_by_kind, requested_by_id, expires_at_ms, resolved_at_ms, created_at_ms
                 FROM order_transfer_requests WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), transfer_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let hash = row_opt_str(&r, "transfer_token_sha256");
        Ok(Some((decode_transfer_request_row(&r)?, hash)))
    }

    pub fn build_timeline_stmt(
        shop_id: &ShopId,
        order_id: &OrderId,
        event_kind: &str,
        actor_label: &str,
        summary: &str,
        details: &Map<String, Value>,
        now_ms: i64,
    ) -> SqlStmt {
        let id = OrderTimelineEventId::new();
        SqlStmt::new(
            "INSERT INTO order_timeline_events (id, shop_id, order_id, event_kind, actor_label, summary, details_json, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&id).into(),
                shop_id.into(),
                order_id.into(),
                event_kind.into(),
                actor_label.into(),
                summary.into(),
                Value::Object(details.clone()).to_string().into(),
                now_ms.into(),
            ],
        )
    }

    pub fn opt_str_sql_val(v: Option<&str>) -> SqlValue {
        opt_str_sql(v)
    }
}
