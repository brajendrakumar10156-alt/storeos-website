//! API key revocation (`revoke_in_secs` support), active-key delete guard,
//! and sales-channel link/unlink mutations.

use crate::crud_service::{dedup_ids, ApiKeyCrudService};
use crate::models::{ApiKeyDto, RevokeApiKeyInput};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{ApiKeyId, EngineError, RequestContext, SalesChannelId, UlidId};
use storeos_mod_common::{commit_with_outbox, guard_write, require_non_empty, OutboxMutation};

pub struct ApiKeyLifecycleService;

impl ApiKeyLifecycleService {
    pub async fn link_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        sales_channel_ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "api_key", "update")?;
        let _ = ApiKeyCrudService::retrieve_api_key(store, ctx, key_id).await?;
        let channels = dedup_ids(sales_channel_ids);
        if channels.is_empty() {
            return Ok(());
        }
        let stmts: Vec<SqlStmt> = channels
            .iter()
            .map(|sc| {
                SqlStmt::new(
                    "INSERT INTO api_key_sales_channels (id, shop_id, api_key_id, sales_channel_id, created_at_ms, deleted_at_ms)
                     VALUES (?, ?, ?, ?, ?, NULL)
                     ON CONFLICT(shop_id, api_key_id, sales_channel_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![
                        UlidId::new().into(),
                        (&ctx.shop_id).into(),
                        key_id.into(),
                        sc.into(),
                        now_ms.into(),
                    ],
                )
            })
            .collect();
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "api_key.sales_channels_linked",
                serde_json::json!({ "id": key_id, "sales_channel_ids": channels }),
            ),
            now_ms,
        )
        .await
        .map(|_| ())
    }

    pub async fn unlink_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        sales_channel_ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "api_key", "update")?;
        let channels = dedup_ids(sales_channel_ids);
        if channels.is_empty() {
            return Ok(());
        }
        let stmts: Vec<SqlStmt> = channels
            .iter()
            .map(|sc| {
                SqlStmt::new(
                    "UPDATE api_key_sales_channels SET deleted_at_ms = ?
                     WHERE shop_id = ? AND api_key_id = ? AND sales_channel_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), key_id.into(), sc.into()],
                )
            })
            .collect();
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "api_key.sales_channels_unlinked",
                serde_json::json!({ "id": key_id, "sales_channel_ids": channels }),
            ),
            now_ms,
        )
        .await
        .map(|_| ())
    }

    pub async fn revoke_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        req: RevokeApiKeyInput,
        now_ms: i64,
    ) -> Result<ApiKeyDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "api_key", "update")?;
        let revoked_by =
            require_non_empty(&req.revoked_by, "INVALID_REVOKED_BY", "revoked_by", 64)?;
        let cur = ApiKeyCrudService::retrieve_api_key(store, ctx, key_id).await?;
        if cur.revoked_at_ms.is_some_and(|at| at <= now_ms) {
            return Err(EngineError::Validation {
                code: "API_KEY_ALREADY_REVOKED",
                message: "API key is already revoked".to_string(),
            });
        }

        let delta_ms = match req.revoke_in_secs {
            Some(secs) if secs > 0 => i64::try_from(secs)
                .ok()
                .and_then(|s| s.checked_mul(1_000))
                .ok_or(EngineError::MathOverflow)?,
            _ => 0,
        };
        let revoked_at_ms = now_ms.checked_add(delta_ms).ok_or(EngineError::MathOverflow)?;
        if let Some(prev_at) = cur.revoked_at_ms
            && revoked_at_ms > prev_at
        {
            return Err(EngineError::Validation {
                code: "CANNOT_EXTEND_REVOCATION",
                message: "Cannot extend an already scheduled API key revocation deadline"
                    .to_string(),
            });
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE api_keys SET revoked_at_ms = ?, revoked_by = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    revoked_at_ms.into(),
                    revoked_by.clone().into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    key_id.into(),
                ],
            )],
            OutboxMutation::named(
                "api_key.revoked",
                serde_json::json!({ "id": key_id, "revoked_at_ms": revoked_at_ms }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "api_key".to_string(),
                id: key_id.to_string(),
            });
        }

        let mut updated = cur;
        updated.revoked_by = Some(revoked_by);
        updated.revoked_at_ms = Some(revoked_at_ms);
        updated.version += 1;
        updated.updated_at_ms = now_ms;
        Ok(updated)
    }

    /// Blocks deleting active/unrevoked keys before revocation.
    pub async fn delete_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "api_key", "delete")?;
        let cur = ApiKeyCrudService::retrieve_api_key(store, ctx, key_id).await?;
        if cur.revoked_at_ms.is_none_or(|at| at > now_ms) {
            return Err(EngineError::Forbidden {
                resource: "api_key".to_string(),
                operation: "cannot_delete_unrevoked_key".to_string(),
            });
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE api_keys SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
                     WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), key_id.into()],
                ),
                SqlStmt::new(
                    "UPDATE api_key_sales_channels SET deleted_at_ms = ?
                     WHERE shop_id = ? AND api_key_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), key_id.into()],
                ),
            ],
            OutboxMutation::named("api_key.deleted", serde_json::json!({ "id": key_id })),
            now_ms,
        )
        .await
        .map(|_| ())
    }
}
