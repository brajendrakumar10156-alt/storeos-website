//! D1/SQLite repository for `cart_locks`, `cart_recovery_tokens`, `cart_reorder_links`,
//! `cart_idempotency_keys`, and abandoned cart sweep queries (`storeos-cart`).

use crate::decoders::decode_cart_row;
use crate::decoders_ops::{decode_cart_lock_row, decode_recovery_token_row, decode_reorder_link_row};
use crate::errors::CartModuleError;
use crate::models::CartRecordDto;
use crate::models_ops::{CartRecoveryTokenDto, RecoveryChannel, ReorderCartLinkDto};
use crate::repository::CartRepository;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    CartId, CartRecoveryTokenId, EngineError, ReorderLinkId, ShopId, UlidId,
};

const RECOVERY_COLS: &str = "id, shop_id, cart_id, token_sha256, stage, channel, expires_at_ms, consumed_at_ms, consumed_by_cart_id, created_at_ms";
const REORDER_COLS: &str = "id, shop_id, source_order_id, customer_id, items_snapshot_json, max_uses, used_count, expires_at_ms, created_at_ms";

pub struct CartOpsRepository;

impl CartOpsRepository {
    /// Distributed DB mutual exclusion lock: purges expired lock before inserting owner row.
    pub async fn acquire_cart_lock(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        let owner = UlidId::new().to_string();
        let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
        let stmts = vec![
            SqlStmt::new(
                "DELETE FROM cart_locks WHERE shop_id = ? AND cart_id = ? AND expires_at_ms <= ?",
                vec![shop_id.into(), cart_id.into(), now_ms.into()],
            ),
            SqlStmt::new(
                "INSERT OR IGNORE INTO cart_locks (shop_id, cart_id, owner_token, acquired_at_ms, expires_at_ms) VALUES (?, ?, ?, ?, ?)",
                vec![
                    shop_id.into(),
                    cart_id.into(),
                    owner.clone().into(),
                    now_ms.into(),
                    expires_at_ms.into(),
                ],
            ),
        ];
        let _ = store.exec_batch_atomic(stmts).await?;

        let row = store
            .query_one_opt(
                "SELECT shop_id, cart_id, owner_token, acquired_at_ms, expires_at_ms FROM cart_locks WHERE shop_id = ? AND cart_id = ? LIMIT 1",
                vec![shop_id.into(), cart_id.into()],
            )
            .await?;
        let held = row
            .as_ref()
            .map(decode_cart_lock_row)
            .transpose()?
            .ok_or_else(|| CartModuleError::Conflict {
                message: format!("Failed to acquire cart lock for '{cart_id}'"),
            })?;
        if held.owner_token != owner {
            return Err(CartModuleError::Conflict {
                message: format!("Cart '{cart_id}' is currently locked by another request"),
            }
            .into());
        }
        Ok(owner)
    }

    pub async fn release_cart_lock(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        cart_id: &CartId,
        owner_token: &str,
    ) -> Result<(), EngineError> {
        let _ = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "DELETE FROM cart_locks WHERE shop_id = ? AND cart_id = ? AND owner_token = ?",
                vec![shop_id.into(), cart_id.into(), owner_token.into()],
            )])
            .await?;
        Ok(())
    }

    pub async fn check_idempotency(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        key: &str,
        expected_op: &str,
        request_hash: &str,
        now_ms: i64,
    ) -> Result<Option<String>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT operation, request_hash, response_json FROM cart_idempotency_keys
                 WHERE shop_id = ? AND idempotency_key = ? AND expires_at_ms > ? LIMIT 1",
                vec![shop_id.into(), key.into(), now_ms.into()],
            )
            .await?;
        if let Some(r) = row {
            let op = storeos_mod_common::row_str(&r, "operation")?;
            let rh = storeos_mod_common::row_str(&r, "request_hash")?;
            if op != expected_op || rh != request_hash {
                return Err(CartModuleError::Conflict {
                    message: format!("Idempotency key '{key}' already bound to different request"),
                }
                .into());
            }
            let payload = storeos_mod_common::row_str(&r, "response_json")?;
            return Ok(Some(payload));
        }
        Ok(None)
    }

    pub fn build_store_idempotency_stmt(
        shop_id: &ShopId,
        key: &str,
        operation: &str,
        request_hash: &str,
        response_json: &str,
        now_ms: i64,
        ttl_ms: i64,
    ) -> Result<SqlStmt, EngineError> {
        let expires = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
        Ok(SqlStmt::new(
            "INSERT OR REPLACE INTO cart_idempotency_keys (shop_id, idempotency_key, operation, request_hash, response_json, created_at_ms, expires_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                shop_id.into(),
                key.into(),
                operation.into(),
                request_hash.into(),
                response_json.into(),
                now_ms.into(),
                expires.into(),
            ],
        ))
    }

    pub async fn list_abandoned_candidates(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idle_before_ms: i64,
        max_stage: u8,
        limit: i64,
    ) -> Result<Vec<CartRecordDto>, EngineError> {
        let capped_limit = limit.clamp(1, 100);
        let sql = "SELECT c.id, c.shop_id, c.store_id, c.sales_channel_id, c.region_id, c.customer_id, c.company_id, c.preferred_stock_location_id, c.session_token_sha256, c.email, c.currency_code, c.locale, c.shipping_pincode, c.tax_identifier_kind, c.tax_identifier_value, c.tax_exemption_reason, c.po_number, c.po_document_ref, c.customer_note, c.free_shipping_threshold_minor, c.applied_promo_codes_json, c.status, c.context_hash_sha256, c.abandoned_winback_stage, c.completion_claimed_at_ms, c.completed_at_ms, c.completed_order_id, c.completed_order_group_id, c.last_op_id, c.version, c.expires_at_ms, c.metadata_json, c.created_at_ms, c.updated_at_ms
             FROM carts c
             WHERE c.shop_id = ?
               AND c.status = 'ACTIVE'
               AND c.deleted_at_ms IS NULL
               AND c.updated_at_ms <= ?
               AND c.abandoned_winback_stage < ?
               AND EXISTS (
                   SELECT 1 FROM cart_line_items li
                   WHERE li.shop_id = c.shop_id AND li.cart_id = c.id AND li.deleted_at_ms IS NULL
               )
             ORDER BY c.updated_at_ms ASC LIMIT ?";
        let res = store
            .query_all(
                sql,
                vec![
                    shop_id.into(),
                    idle_before_ms.into(),
                    i64::from(max_stage).into(),
                    capped_limit.into(),
                ],
            )
            .await?;
        res.rows.iter().map(decode_cart_row).collect()
    }

    pub async fn find_recovery_token_by_hash(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        token_sha256: &str,
    ) -> Result<Option<CartRecoveryTokenDto>, EngineError> {
        let sql = format!(
            "SELECT {RECOVERY_COLS} FROM cart_recovery_tokens WHERE shop_id = ? AND token_sha256 = ? LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), token_sha256.into()])
            .await?;
        row.as_ref().map(decode_recovery_token_row).transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_recovery_token(
        store: &dyn SqlStore,
        id: &CartRecoveryTokenId,
        shop_id: &ShopId,
        cart_id: &CartId,
        token_sha256: &str,
        stage: u8,
        channel: RecoveryChannel,
        expires_at_ms: i64,
        now_ms: i64,
    ) -> Result<CartRecoveryTokenDto, EngineError> {
        let _ = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO cart_recovery_tokens (id, shop_id, cart_id, token_sha256, stage, channel, expires_at_ms, consumed_at_ms, consumed_by_cart_id, created_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?)",
                vec![
                    id.into(),
                    shop_id.into(),
                    cart_id.into(),
                    token_sha256.into(),
                    i64::from(stage).into(),
                    channel.to_string().into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        Ok(CartRecoveryTokenDto {
            id: id.clone(),
            shop_id: shop_id.clone(),
            cart_id: cart_id.clone(),
            token_sha256: token_sha256.to_string(),
            stage,
            channel,
            expires_at_ms,
            consumed_at_ms: None,
            consumed_by_cart_id: None,
            created_at_ms: now_ms,
        })
    }

    pub async fn find_reorder_link_by_hash(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        token_sha256: &str,
        plain_path: Option<&str>,
    ) -> Result<Option<ReorderCartLinkDto>, EngineError> {
        let sql = format!(
            "SELECT {REORDER_COLS} FROM cart_reorder_links WHERE shop_id = ? AND token_sha256 = ? LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), token_sha256.into()])
            .await?;
        row.as_ref()
            .map(|r| decode_reorder_link_row(r, plain_path))
            .transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_reorder_link_insert(
        id: &ReorderLinkId,
        shop_id: &ShopId,
        token_sha256: &str,
        source_order_id: &storeos_kernel::types::OrderId,
        customer_id: Option<&storeos_kernel::types::CustomerId>,
        items_json: &str,
        max_uses: i64,
        expires_at_ms: i64,
        now_ms: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO cart_reorder_links (id, shop_id, token_sha256, source_order_id, customer_id, items_snapshot_json, max_uses, used_count, expires_at_ms, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
            vec![
                id.into(),
                shop_id.into(),
                token_sha256.into(),
                source_order_id.into(),
                CartRepository::opt_sm_id(None).take_opt_str_or_cust(customer_id),
                items_json.into(),
                max_uses.into(),
                expires_at_ms.into(),
                now_ms.into(),
            ],
        )
    }
}

trait OptCustSql {
    fn take_opt_str_or_cust(self, cust: Option<&storeos_kernel::types::CustomerId>) -> storeos_kernel::db::SqlValue;
}

impl OptCustSql for storeos_kernel::db::SqlValue {
    fn take_opt_str_or_cust(self, cust: Option<&storeos_kernel::types::CustomerId>) -> storeos_kernel::db::SqlValue {
        match cust {
            Some(c) => c.into(),
            None => storeos_kernel::db::SqlValue::Null,
        }
    }
}
