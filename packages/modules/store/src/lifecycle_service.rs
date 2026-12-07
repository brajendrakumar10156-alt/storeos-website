//! Soft-delete (with domain quarantine cascade), OCC restore, operational & subscription status helpers.

use crate::domain_repository::StoreDomainRepository;
use crate::models::{
    subscription_to_str, StoreDto, StoreVersionInput, UpdateStoreOperationalStatusInput,
    UpdateStoreSubscriptionInput,
};
use crate::repository::{opt_text, StoreRepository};
use crate::service::StoreService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{Actor, EngineError, RequestContext, ShopId, SubscriptionState};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_platform, row_opt_str, row_str, OutboxMutation,
};

pub const STORE_DELETE_DOMAIN_QUARANTINE_MS: i64 = 30 * 86_400_000;

pub async fn soft_delete_store_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    req: StoreVersionInput,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "store", "delete")?;
    let quarantine_until = now_ms.saturating_add(STORE_DELETE_DOMAIN_QUARANTINE_MS);
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![
            SqlStmt::new(
                "UPDATE stores SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), req.expected_version.into()],
            ),
            SqlStmt::new(
                "UPDATE store_domains SET deleted_at_ms = ?, is_primary = 0, quarantine_until_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), quarantine_until.into(), now_ms.into(), (&ctx.shop_id).into()],
            ),
        ],
        OutboxMutation::named("store.deleted", serde_json::json!({ "shop_id": ctx.shop_id })),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Store not found, already deleted, or stale version".to_string(),
        });
    }
    Ok(())
}

pub async fn restore_store_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    req: StoreVersionInput,
    now_ms: i64,
) -> Result<StoreDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "store", "restore")?;
    if let Some(target_row) = store
        .query_one_opt(
            "SELECT slug, primary_domain FROM stores WHERE id = ? AND deleted_at_ms IS NOT NULL LIMIT 1",
            vec![(&ctx.shop_id).into()],
        )
        .await?
    {
        let slug = row_str(&target_row, "slug")?;
        let domain = row_opt_str(&target_row, "primary_domain");
        if let Some(conflict) = store
            .query_one_opt(
                "SELECT id FROM stores WHERE id != ? AND deleted_at_ms IS NULL AND (slug = ? OR (? IS NOT NULL AND primary_domain = ?)) LIMIT 1",
                vec![(&ctx.shop_id).into(), slug.into(), opt_text(&domain), opt_text(&domain)],
            )
            .await?
        {
            let cid = row_str(&conflict, "id")?;
            return Err(EngineError::Conflict {
                message: format!("Cannot restore store; slug or primary_domain conflicts with '{cid}'"),
            });
        }
        if let Some(ref dom) = domain
            && StoreDomainRepository::has_cross_table_domain_conflict(store, dom, &ctx.shop_id).await?
        {
            return Err(EngineError::Conflict {
                message: format!("Cannot restore store; domain '{dom}' is registered on another store"),
            });
        }
    }
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![SqlStmt::new(
            "UPDATE stores SET deleted_at_ms = NULL, updated_at_ms = ?, version = version + 1 WHERE id = ? AND version = ? AND deleted_at_ms IS NOT NULL",
            vec![now_ms.into(), (&ctx.shop_id).into(), req.expected_version.into()],
        )],
        OutboxMutation::named("store.restored", serde_json::json!({ "shop_id": ctx.shop_id })),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Store not soft-deleted or stale version".to_string(),
        });
    }
    let _ = StoreRepository::find_by_id;
    StoreService::retrieve_store(store, ctx, &ctx.shop_id).await
}

pub async fn update_subscription_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    req: UpdateStoreSubscriptionInput,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_platform(ctx, "store", "update")?;
    if req.target_shop_id != ctx.shop_id {
        return Err(EngineError::Forbidden {
            resource: "store".to_string(),
            operation: "context_shop_mismatch".to_string(),
        });
    }
    let state_str = subscription_to_str(req.subscription);
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![SqlStmt::new(
            "UPDATE stores SET subscription_state = ?, updated_at_ms = ?, version = version + 1 WHERE id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![state_str.into(), now_ms.into(), (&req.target_shop_id).into(), req.expected_version.into()],
        )],
        OutboxMutation::named(
            "store.subscription_updated",
            serde_json::json!({ "shop_id": req.target_shop_id, "subscription": state_str }),
        ),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Store not found or stale version".to_string(),
        });
    }
    Ok(())
}

/// Builds an idempotent SQL statement syncing `stores.subscription_state` (`version + 1`).
pub fn build_sync_subscription_state_stmt(
    target_shop_id: &ShopId,
    state: SubscriptionState,
    now_ms: i64,
) -> SqlStmt {
    let state_str = subscription_to_str(state);
    SqlStmt::new(
        "UPDATE stores SET subscription_state = ?, updated_at_ms = ?, version = version + 1 WHERE id = ? AND deleted_at_ms IS NULL",
        vec![state_str.into(), now_ms.into(), target_shop_id.into()],
    )
}

/// Syncs `stores.subscription_state` from `platform_billing` (`PlatformAdmin` OR `SystemJob`),
/// returning `Ok(false)` safely when the store row does not exist or is soft-deleted.
pub async fn sync_platform_subscription_state_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    target_shop_id: &ShopId,
    subscription: SubscriptionState,
    now_ms: i64,
) -> Result<bool, EngineError> {
    if ctx.resiliency.read_only_mode {
        return Err(EngineError::Transient(
            "Store is temporarily in read-only resiliency mode".to_string(),
        ));
    }
    match &ctx.actor {
        Actor::PlatformAdmin { .. } => guard_platform(ctx, "store", "update")?,
        Actor::SystemJob { .. } => {}
        _ => {
            return Err(EngineError::Forbidden {
                resource: "store".to_string(),
                operation: "sync_subscription_state".to_string(),
            });
        }
    }
    let state_str = subscription_to_str(subscription);
    let mut outbox_ctx = ctx.clone();
    outbox_ctx.shop_id = target_shop_id.clone();
    let res = commit_with_outbox(
        store,
        sink,
        &outbox_ctx,
        vec![build_sync_subscription_state_stmt(target_shop_id, subscription, now_ms)],
        OutboxMutation::named(
            "store.subscription_synced",
            serde_json::json!({ "shop_id": target_shop_id, "subscription": state_str }),
        ),
        now_ms,
    )
    .await?;
    Ok(res.first().is_some_and(|r| r.rows_affected > 0))
}

pub async fn update_operational_status_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    req: UpdateStoreOperationalStatusInput,
    now_ms: i64,
) -> Result<StoreDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
    let status_str = req.operational_status.as_str();
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![SqlStmt::new(
            "UPDATE stores SET operational_status = ?, updated_at_ms = ?, version = version + 1 WHERE id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![status_str.into(), now_ms.into(), (&ctx.shop_id).into(), req.expected_version.into()],
        )],
        OutboxMutation::named(
            "store.operational_status_updated",
            serde_json::json!({ "shop_id": ctx.shop_id, "operational_status": status_str }),
        ),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Store not found or stale version".to_string(),
        });
    }
    StoreService::retrieve_store(store, ctx, &ctx.shop_id).await
}
