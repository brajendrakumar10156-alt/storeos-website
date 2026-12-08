//! Global `User` CRUD (`create_user`, `retrieve_user`, `update_user`, `update_own_profile`).

use crate::models::{
    CreateUserInput, ListPageFilter, UpdateOwnProfileInput, UpdateUserInput, UserDto,
    UserVersionInput,
};
use crate::repository::{opt_text, UserRepository};
use crate::validators::{
    encode_safe_metadata, normalize_email, normalize_pagination, sanitize_opt_name,
    validate_avatar_url,
};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{Actor, EngineError, PageSize, PaginatedResponse, RequestContext, UserId};
use storeos_mod_common::{
    commit_with_outbox, guard_platform, guard_read, guard_write, row_i64, row_str, OutboxMutation,
};

async fn ensure_shop_user_scope(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    user_id: &UserId,
    allow_deleted_membership: bool,
) -> Result<(), EngineError> {
    if matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
        return Ok(());
    }
    let deleted_filter = if allow_deleted_membership {
        ""
    } else {
        " AND deleted_at_ms IS NULL"
    };
    let sql = format!(
        "SELECT id FROM shop_memberships WHERE shop_id = ? AND user_id = ?{deleted_filter} LIMIT 1"
    );
    if store
        .query_one_opt(&sql, vec![(&ctx.shop_id).into(), user_id.into()])
        .await?
        .is_none()
    {
        return Err(EngineError::NotFound {
            entity: "user".to_string(),
            id: user_id.to_string(),
        });
    }
    Ok(())
}

pub struct UserProfileService;

impl UserProfileService {
    pub async fn create_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateUserInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "create")?;
        let email = normalize_email(&req.email)?;
        let first_name = sanitize_opt_name(req.first_name.as_deref(), "First name")?;
        let last_name = sanitize_opt_name(req.last_name.as_deref(), "Last name")?;
        let avatar_url = validate_avatar_url(req.avatar_url.as_deref())?;
        let meta_json = encode_safe_metadata(&req.metadata)?;
        let uid = UserId::new();

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO users (id, email, first_name, last_name, avatar_url, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&uid).into(),
                    email.clone().into(),
                    opt_text(&first_name),
                    opt_text(&last_name),
                    opt_text(&avatar_url),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named("user.created", serde_json::json!({ "user_id": uid })),
            now_ms,
        )
        .await?;

        Ok(UserDto {
            id: uid,
            email,
            first_name,
            last_name,
            avatar_url,
            metadata: req.metadata,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    pub async fn retrieve_user(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        user_id: &UserId,
    ) -> Result<UserDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        ensure_shop_user_scope(store, ctx, user_id, false).await?;
        UserRepository::find_user_by_id(store, user_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "user".to_string(),
                id: user_id.to_string(),
            })
    }

    pub async fn list_users(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<Vec<UserDto>, EngineError> {
        let (limit, offset) = normalize_pagination(filter.take, filter.skip)?;
        let scope_shop = if matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
            guard_platform(ctx, "user", "read")?;
            None
        } else {
            guard_read(ctx, &ctx.shop_id, "user", "read")?;
            Some(&ctx.shop_id)
        };
        UserRepository::list_users(store, scope_shop, filter.with_deleted, limit, offset).await
    }

    pub async fn list_and_count_users(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<PaginatedResponse<UserDto>, EngineError> {
        let (limit, offset) = normalize_pagination(filter.take, filter.skip)?;
        let page = match filter.take {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let scope_shop = if matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
            guard_platform(ctx, "user", "read")?;
            None
        } else {
            guard_read(ctx, &ctx.shop_id, "user", "read")?;
            Some(&ctx.shop_id)
        };
        let items =
            UserRepository::list_users(store, scope_shop, filter.with_deleted, limit, offset)
                .await?;
        let count = UserRepository::count_users(store, scope_shop, filter.with_deleted).await?;
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn soft_delete_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        user_id: &UserId,
        req: UserVersionInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "delete")?;
        ensure_shop_user_scope(store, ctx, user_id, false).await?;
        if UserRepository::count_user_owned_shops(store, user_id).await? > 0 {
            return Err(EngineError::Forbidden {
                resource: "user".to_string(),
                operation: "cannot_delete_active_store_owner".to_string(),
            });
        }
        let other_shops_row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM shop_memberships
                 WHERE user_id = ? AND shop_id != ? AND is_active = 1 AND deleted_at_ms IS NULL",
                vec![user_id.into(), (&ctx.shop_id).into()],
            )
            .await?;
        let other_active = other_shops_row
            .as_ref()
            .map(|r| row_i64(r, "cnt"))
            .transpose()?
            .unwrap_or(0);

        let check_user_stmt = other_active == 0 || matches!(ctx.actor, Actor::PlatformAdmin { .. });
        let mut stmts = Vec::with_capacity(2);
        if check_user_stmt {
            stmts.push(SqlStmt::new(
                "UPDATE users SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), user_id.into(), req.expected_version.into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE shop_memberships SET is_active = 0, deleted_at_ms = ?, updated_at_ms = ?, token_version = token_version + 1, version = version + 1
                 WHERE user_id = ? AND shop_id = ? AND is_owner = 0 AND deleted_at_ms IS NULL
                   AND EXISTS (SELECT 1 FROM users u WHERE u.id = ? AND u.deleted_at_ms = ?)",
                vec![
                    now_ms.into(),
                    now_ms.into(),
                    user_id.into(),
                    (&ctx.shop_id).into(),
                    user_id.into(),
                    now_ms.into(),
                ],
            ));
        } else {
            stmts.push(SqlStmt::new(
                "UPDATE shop_memberships SET is_active = 0, deleted_at_ms = ?, updated_at_ms = ?, token_version = token_version + 1, version = version + 1
                 WHERE user_id = ? AND shop_id = ? AND is_owner = 0 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), user_id.into(), (&ctx.shop_id).into()],
            ));
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("user.deleted", serde_json::json!({ "user_id": user_id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "User not found, already deleted, or stale version".to_string(),
            });
        }
        Ok(())
    }

    pub async fn restore_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        user_id: &UserId,
        req: UserVersionInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "restore")?;
        ensure_shop_user_scope(store, ctx, user_id, true).await?;
        if let Some(target_row) = store
            .query_one_opt(
                "SELECT email FROM users WHERE id = ? AND deleted_at_ms IS NOT NULL LIMIT 1",
                vec![user_id.into()],
            )
            .await?
        {
            let email = row_str(&target_row, "email")?;
            if let Some(conflict) = UserRepository::find_user_by_email(store, &email).await?
                && conflict.id != *user_id
            {
                return Err(EngineError::Conflict {
                    message: format!("Cannot restore user; active email '{email}' is already in use"),
                });
            }
        }
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE users SET deleted_at_ms = NULL, updated_at_ms = ?, version = version + 1 WHERE id = ? AND version = ? AND deleted_at_ms IS NOT NULL",
                vec![now_ms.into(), user_id.into(), req.expected_version.into()],
            )],
            OutboxMutation::named("user.restored", serde_json::json!({ "user_id": user_id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "User not soft-deleted or stale version".to_string(),
            });
        }
        UserRepository::find_user_by_id(store, user_id)
            .await?
            .ok_or_else(|| EngineError::NotFound { entity: "user".to_string(), id: user_id.to_string() })
    }

    pub async fn update_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        user_id: &UserId,
        req: UpdateUserInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "update")?;
        let cur = Self::retrieve_user(store, ctx, user_id).await?;
        if cur.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Stale user version: expected {}, found {}",
                    req.expected_version, cur.version
                ),
            });
        }
        let first_name = match req.first_name {
            Some(v) => sanitize_opt_name(v.as_deref(), "First name")?,
            None => cur.first_name,
        };
        let last_name = match req.last_name {
            Some(v) => sanitize_opt_name(v.as_deref(), "Last name")?,
            None => cur.last_name,
        };
        let avatar_url = match req.avatar_url {
            Some(v) => validate_avatar_url(v.as_deref())?,
            None => cur.avatar_url,
        };
        let next_meta = req.metadata.unwrap_or(cur.metadata);
        let meta_json = encode_safe_metadata(&next_meta)?;

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE users SET first_name = ?, last_name = ?, avatar_url = ?, metadata_json = ?, version = version + 1, updated_at_ms = ?
                 WHERE id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    opt_text(&first_name),
                    opt_text(&last_name),
                    opt_text(&avatar_url),
                    meta_json.into(),
                    now_ms.into(),
                    user_id.into(),
                    req.expected_version.into(),
                ],
            )],
            OutboxMutation::named("user.updated", serde_json::json!({ "user_id": user_id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Concurrent user update detected".to_string(),
            });
        }

        Ok(UserDto {
            id: cur.id,
            email: cur.email,
            first_name,
            last_name,
            avatar_url,
            metadata: next_meta,
            version: req.expected_version + 1,
            created_at_ms: cur.created_at_ms,
            updated_at_ms: now_ms,
        })
    }

    pub async fn update_own_profile(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateOwnProfileInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        let uid = match &ctx.actor {
            Actor::PlatformAdmin { user_id } => user_id.clone(),
            Actor::MerchantMember { user_id, .. } => {
                ctx.require_store_mutation()?;
                let mem = UserRepository::find_membership_by_shop_user(store, &ctx.shop_id, user_id)
                    .await?
                    .ok_or_else(|| EngineError::Forbidden {
                        resource: "user_self".to_string(),
                        operation: "missing_membership".to_string(),
                    })?;
                if !mem.is_active {
                    return Err(EngineError::Forbidden {
                        resource: "user_self".to_string(),
                        operation: "inactive_staff_self_update".to_string(),
                    });
                }
                user_id.clone()
            }
            _ => {
                return Err(EngineError::Forbidden {
                    resource: "user_self".to_string(),
                    operation: "write".to_string(),
                });
            }
        };

        let cur = UserRepository::find_user_by_id(store, &uid)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "user".to_string(),
                id: uid.to_string(),
            })?;
        let first_name = match req.first_name {
            Some(v) => sanitize_opt_name(v.as_deref(), "First name")?,
            None => cur.first_name,
        };
        let last_name = match req.last_name {
            Some(v) => sanitize_opt_name(v.as_deref(), "Last name")?,
            None => cur.last_name,
        };
        let avatar_url = match req.avatar_url {
            Some(v) => validate_avatar_url(v.as_deref())?,
            None => cur.avatar_url,
        };

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE users SET first_name = ?, last_name = ?, avatar_url = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND deleted_at_ms IS NULL",
                vec![
                    opt_text(&first_name),
                    opt_text(&last_name),
                    opt_text(&avatar_url),
                    now_ms.into(),
                    (&uid).into(),
                ],
            )],
            OutboxMutation::named(
                "user.profile.self_updated",
                serde_json::json!({ "user_id": uid }),
            ),
            now_ms,
        )
        .await?;

        Ok(UserDto {
            id: cur.id,
            email: cur.email,
            first_name,
            last_name,
            avatar_url,
            metadata: cur.metadata,
            version: cur.version + 1,
            created_at_ms: cur.created_at_ms,
            updated_at_ms: now_ms,
        })
    }
}
