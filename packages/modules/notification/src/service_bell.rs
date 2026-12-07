//! RBAC-Scoped Keyset-Cursor In-App Bell Feed (`ADMIN`/`SELLER`/`BUYER`) (`service_bell.rs`).

use crate::decoders_ops::decode_in_app_row;
use crate::inputs::{CreateInAppInput, ListInAppQuery};
use crate::models_ops::{BellFeedPage, InAppNotificationDto};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{
    Actor, CustomerId, EngineError, InAppNotificationId, RequestContext,
};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, require_non_empty, OutboxMutation};

fn validate_action_url_opt(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(t) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if t.starts_with('/') && !t.starts_with("//") && !t.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Ok(Some(t.to_string()));
    }
    Ok(Some(validate_public_https_url(t)?))
}

fn validate_surface(raw: &str) -> Result<String, EngineError> {
    let up = raw.trim().to_ascii_uppercase();
    match up.as_str() {
        "ADMIN" | "SELLER" | "BUYER" => Ok(up),
        _ => Err(EngineError::Validation {
            code: "INVALID_BELL_SURFACE",
            message: "Bell surface must be ADMIN, SELLER, or BUYER".into(),
        }),
    }
}

pub fn bell_row_visible_to_caller(
    dto: &InAppNotificationDto,
    caller_privileges: &[String],
    caller_is_admin: bool,
    caller_seller_id: Option<&str>,
    caller_customer_id: Option<&CustomerId>,
) -> bool {
    if dto.surface == "SELLER"
        && dto
            .recipient_seller_id
            .as_deref()
            .is_some_and(|sid| caller_seller_id != Some(sid))
    {
        return false;
    }
    if dto.surface == "BUYER"
        && dto
            .recipient_customer_id
            .as_ref()
            .is_some_and(|cid| caller_customer_id != Some(cid))
    {
        return false;
    }
    if dto.admin_only && !caller_is_admin {
        return false;
    }
    if !caller_is_admin
        && dto
            .required_privileges
            .iter()
            .any(|req| !caller_privileges.iter().any(|p| p == req || p == "*"))
    {
        return false;
    }
    true
}

pub async fn create_in_app_notification(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreateInAppInput,
    now_ms: i64,
) -> Result<InAppNotificationDto, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }) {
        guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    }
    let surface = validate_surface(&input.surface)?;
    let category = require_non_empty(&input.category, "INVALID_BELL_CATEGORY", "category", 60)?;
    let title = require_non_empty(&input.title, "INVALID_BELL_TITLE", "title", 180)?;
    let body = require_non_empty(&input.body, "INVALID_BELL_BODY", "body", 1000)?;
    let action_url = validate_action_url_opt(input.action_url.as_deref())?;
    let priv_json = serde_json::to_string(&input.required_privileges)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;

    let id = InAppNotificationId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO in_app_notifications (
            id, shop_id, surface, recipient_user_id, recipient_seller_id, recipient_customer_id,
            category, title, body, action_url, required_privileges_json, admin_only,
            is_failure_group, failure_group_key, occurrence_count, is_read, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 0, ?, ?)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            surface.as_str().into(),
            input.recipient_user_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.recipient_seller_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.recipient_customer_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            category.as_str().into(),
            title.as_str().into(),
            body.as_str().into(),
            action_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            priv_json.as_str().into(),
            input.admin_only.into(),
            input.failure_group_key.is_some().into(),
            input.failure_group_key.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    let ev = OutboxMutation::named(
        "notification.bell.created",
        json!({ "shop_id": ctx.shop_id.as_str(), "id": id.as_str(), "surface": surface }),
    );
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;

    let row = store_db
        .query_one_opt(
            "SELECT * FROM in_app_notifications WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "in_app_notifications".into(),
            id: id.as_str().to_string(),
        })?;
    decode_in_app_row(&row)
}

pub async fn list_in_app_notifications(
    store_db: &dyn SqlStore,
    ctx: &RequestContext,
    query: ListInAppQuery,
    caller_privileges: &[String],
    caller_is_admin: bool,
    caller_seller_id: Option<&str>,
) -> Result<BellFeedPage, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    let surface = validate_surface(&query.surface)?;
    let mut caller_customer_id: Option<CustomerId> = None;
    match &ctx.actor {
        Actor::PublishableStorefront { customer_id: Some(cid), .. } if surface == "BUYER" => {
            caller_customer_id = Some(cid.clone());
        }
        Actor::PublishableStorefront { .. } => {
            return Err(EngineError::Forbidden {
                resource: "in_app_notifications".into(),
                operation: "surface_denied".into(),
            });
        }
        _ => guard_read(ctx, &ctx.shop_id, "notification", "read")?,
    }

    let page_limit = usize::try_from(query.limit.clamp(1, 50)).unwrap_or(20);
    let mut scan_ts = query.cursor_created_at_ms;
    let mut scan_id = query.cursor_id.map(|id| id.as_str().to_string());
    let mut visible: Vec<InAppNotificationDto> = Vec::with_capacity(page_limit + 1);

    loop {
        let batch = if let (Some(ts), Some(sid)) = (scan_ts, &scan_id) {
            store_db
                .query_all(
                    "SELECT * FROM in_app_notifications
                     WHERE shop_id = ? AND surface = ? AND dismissed_at_ms IS NULL
                       AND (created_at_ms < ? OR (created_at_ms = ? AND id < ?))
                     ORDER BY created_at_ms DESC, id DESC LIMIT 50",
                    vec![(&ctx.shop_id).into(), surface.as_str().into(), ts.into(), ts.into(), sid.as_str().into()],
                )
                .await?
        } else {
            store_db
                .query_all(
                    "SELECT * FROM in_app_notifications
                     WHERE shop_id = ? AND surface = ? AND dismissed_at_ms IS NULL
                     ORDER BY created_at_ms DESC, id DESC LIMIT 50",
                    vec![(&ctx.shop_id).into(), surface.as_str().into()],
                )
                .await?
        };
        if batch.rows.is_empty() {
            break;
        }
        let fetched = batch.rows.len();
        for r in &batch.rows {
            let dto = decode_in_app_row(r)?;
            scan_ts = Some(dto.created_at_ms);
            scan_id = Some(dto.id.as_str().to_string());
            if bell_row_visible_to_caller(&dto, caller_privileges, caller_is_admin, caller_seller_id, caller_customer_id.as_ref()) {
                visible.push(dto);
                if visible.len() > page_limit {
                    break;
                }
            }
        }
        if visible.len() > page_limit || fetched < 50 {
            break;
        }
    }

    let has_more = visible.len() > page_limit;
    if has_more {
        visible.truncate(page_limit);
    }
    let next_cursor = if has_more {
        visible.last().map(|d| (d.created_at_ms, d.id.as_str().to_string()))
    } else {
        None
    };

    let unread_res = store_db
        .query_all(
            "SELECT * FROM in_app_notifications
             WHERE shop_id = ? AND surface = ? AND is_read = 0 AND dismissed_at_ms IS NULL
             ORDER BY created_at_ms DESC LIMIT 500",
            vec![(&ctx.shop_id).into(), surface.as_str().into()],
        )
        .await?;
    let mut unread_count = 0_i64;
    for r in &unread_res.rows {
        let dto = decode_in_app_row(r)?;
        if bell_row_visible_to_caller(&dto, caller_privileges, caller_is_admin, caller_seller_id, caller_customer_id.as_ref()) {
            unread_count += 1;
        }
    }

    Ok(BellFeedPage { items: visible, unread_count, next_cursor })
}

#[allow(clippy::too_many_arguments)]
async fn mutate_bell_state(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    id: &InAppNotificationId,
    caller_privileges: &[String],
    caller_is_admin: bool,
    dismiss: bool,
    now_ms: i64,
) -> Result<InAppNotificationDto, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    let caller_cid = match &ctx.actor {
        Actor::PublishableStorefront { customer_id: Some(cid), .. } => Some(cid.clone()),
        _ => {
            guard_read(ctx, &ctx.shop_id, "notification", "read")?;
            None
        }
    };
    let row = store_db
        .query_one_opt(
            "SELECT * FROM in_app_notifications WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "in_app_notifications".into(),
            id: id.as_str().to_string(),
        })?;
    let dto = decode_in_app_row(&row)?;
    if !bell_row_visible_to_caller(&dto, caller_privileges, caller_is_admin, None, caller_cid.as_ref()) {
        return Err(EngineError::Forbidden {
            resource: "in_app_notifications".into(),
            operation: "hidden_bell_mutation_denied".into(),
        });
    }
    let stmt = if dismiss {
        SqlStmt::new(
            "UPDATE in_app_notifications SET dismissed_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
        )
    } else {
        SqlStmt::new(
            "UPDATE in_app_notifications SET is_read = 1, read_at_ms = COALESCE(read_at_ms, ?), updated_at_ms = ? WHERE shop_id = ? AND id = ?",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
        )
    };
    let ev = OutboxMutation::named("notification.bell.updated", json!({ "id": id.as_str(), "dismiss": dismiss }));
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;
    let updated = store_db
        .query_one_opt(
            "SELECT * FROM in_app_notifications WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "in_app_notifications".into(),
            id: id.as_str().to_string(),
        })?;
    decode_in_app_row(&updated)
}

pub async fn mark_in_app_read(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    id: &InAppNotificationId,
    caller_privileges: &[String],
    caller_is_admin: bool,
    now_ms: i64,
) -> Result<InAppNotificationDto, EngineError> {
    mutate_bell_state(store_db, sink, ctx, id, caller_privileges, caller_is_admin, false, now_ms).await
}

pub async fn dismiss_in_app(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    id: &InAppNotificationId,
    caller_privileges: &[String],
    caller_is_admin: bool,
    now_ms: i64,
) -> Result<(), EngineError> {
    let _ = mutate_bell_state(store_db, sink, ctx, id, caller_privileges, caller_is_admin, true, now_ms).await?;
    Ok(())
}
