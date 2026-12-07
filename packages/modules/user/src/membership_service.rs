//! Multi-store `ShopMembership` lifecycle: direct add, list, retrieve, update,
//! 1ms owner panic revoke, removal (owner-protected), and atomic ownership transfer.

use crate::models::{
    AddMemberDirectInput, ListPageFilter, ShopMemberViewDto, ShopMembershipDto,
    TransferOwnershipInput, UpdateMembershipInput, UserDto,
};
use crate::repository::{opt_hour, opt_role_id, opt_text, UserRepository};
use crate::validators::{
    normalize_email, normalize_pagination, resolve_role_permissions, sanitize_opt_name,
    validate_ist_shift_hours,
};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PageSize, PaginatedResponse, RequestContext, ShopMembershipId, UserId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_read, guard_write, OutboxMutation,
};
use storeos_rbac::StaffRolePreset;

pub struct MembershipService;

impl MembershipService {
    pub async fn add_member_direct(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AddMemberDirectInput,
        now_ms: i64,
    ) -> Result<ShopMemberViewDto, EngineError> {
        if req.is_owner {
            guard_owner_or_admin(ctx, &ctx.shop_id, "user_membership", "create_owner")?;
        } else {
            guard_write(ctx, &ctx.shop_id, "user", "create")?;
        }
        validate_ist_shift_hours(req.allowed_shift_start_ist, req.allowed_shift_end_ist)?;
        let email = normalize_email(&req.email)?;
        let perms = resolve_role_permissions(
            ctx,
            req.role_preset,
            &req.custom_permissions,
            req.is_owner,
        )?;
        let perms_json =
            serde_json::to_string(&perms).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let existing_user = UserRepository::find_user_by_email(store, &email).await?;
        let (user_dto, is_new_user) = match existing_user {
            Some(u) => {
                if UserRepository::find_membership_by_shop_user(store, &ctx.shop_id, &u.id)
                    .await?
                    .is_some()
                {
                    return Err(EngineError::Conflict {
                        message: format!("User '{email}' already belongs to this store"),
                    });
                }
                (u, false)
            }
            None => (
                UserDto {
                    id: UserId::new(),
                    email,
                    first_name: sanitize_opt_name(req.first_name.as_deref(), "First name")?,
                    last_name: sanitize_opt_name(req.last_name.as_deref(), "Last name")?,
                    avatar_url: None,
                    metadata: serde_json::Map::new(),
                    version: 1,
                    created_at_ms: now_ms,
                    updated_at_ms: now_ms,
                },
                true,
            ),
        };

        let membership_id = ShopMembershipId::new();
        let mut stmts = Vec::with_capacity(2);
        if is_new_user {
            stmts.push(SqlStmt::new(
                "INSERT INTO users (id, email, first_name, last_name, avatar_url, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, NULL, '{}', 1, ?, ?, NULL)",
                vec![
                    (&user_dto.id).into(),
                    user_dto.email.clone().into(),
                    opt_text(&user_dto.first_name),
                    opt_text(&user_dto.last_name),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }
        stmts.push(SqlStmt::new(
            "INSERT INTO shop_memberships (id, shop_id, user_id, role_id, role_preset, custom_permissions_json, is_owner, is_active, token_version, allowed_shift_start_ist, allowed_shift_end_ist, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 1, 1, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&membership_id).into(),
                (&ctx.shop_id).into(),
                (&user_dto.id).into(),
                opt_role_id(&req.role_id),
                req.role_preset.as_str().into(),
                perms_json.into(),
                req.is_owner.into(),
                opt_hour(req.allowed_shift_start_ist),
                opt_hour(req.allowed_shift_end_ist),
                now_ms.into(),
                now_ms.into(),
            ],
        ));

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "user.membership.created",
                serde_json::json!({ "membership_id": membership_id, "user_id": user_dto.id }),
            ),
            now_ms,
        )
        .await?;

        Ok(ShopMemberViewDto {
            membership: ShopMembershipDto {
                id: membership_id,
                shop_id: ctx.shop_id.clone(),
                user_id: user_dto.id.clone(),
                role_id: req.role_id,
                role_preset: req.role_preset,
                permissions: perms,
                is_owner: req.is_owner,
                is_active: true,
                token_version: 1,
                allowed_shift_start_ist: req.allowed_shift_start_ist,
                allowed_shift_end_ist: req.allowed_shift_end_ist,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            },
            user: user_dto,
        })
    }

    pub async fn list_members(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<Vec<ShopMemberViewDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        let (limit, offset) = normalize_pagination(filter.take, filter.skip)?;
        UserRepository::list_shop_members(store, &ctx.shop_id, filter.include_inactive, limit, offset)
            .await
    }

    pub async fn list_and_count_members(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<PaginatedResponse<ShopMemberViewDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        let (limit, offset) = normalize_pagination(filter.take, filter.skip)?;
        let page = match filter.take {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let items = UserRepository::list_shop_members(
            store,
            &ctx.shop_id,
            filter.include_inactive,
            limit,
            offset,
        )
        .await?;
        let count =
            UserRepository::count_shop_members(store, &ctx.shop_id, filter.include_inactive).await?;
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn retrieve_membership(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
    ) -> Result<ShopMembershipDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        UserRepository::find_membership_by_id(store, &ctx.shop_id, membership_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "shop_membership".to_string(),
                id: membership_id.to_string(),
            })
    }

    pub async fn update_membership(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
        req: UpdateMembershipInput,
        now_ms: i64,
    ) -> Result<ShopMembershipDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "update")?;
        let cur = Self::retrieve_membership(store, ctx, membership_id).await?;
        if cur.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Stale membership version: expected {}, found {}",
                    req.expected_version, cur.version
                ),
            });
        }
        let next_preset = req.role_preset.unwrap_or(cur.role_preset);
        let next_role_id = req.role_id.unwrap_or(cur.role_id);
        let next_perms = if let Some(ref custom) = req.custom_permissions {
            resolve_role_permissions(ctx, next_preset, custom, cur.is_owner)?
        } else if req.role_preset.is_some() && next_preset != cur.role_preset {
            resolve_role_permissions(ctx, next_preset, &[], cur.is_owner)?
        } else {
            cur.permissions
        };
        let next_start = req.allowed_shift_start_ist.unwrap_or(cur.allowed_shift_start_ist);
        let next_end = req.allowed_shift_end_ist.unwrap_or(cur.allowed_shift_end_ist);
        validate_ist_shift_hours(next_start, next_end)?;
        let next_active = req.is_active.unwrap_or(cur.is_active);
        if cur.is_owner && !next_active {
            return Err(EngineError::Forbidden {
                resource: "user_membership".to_string(),
                operation: "cannot_deactivate_owner".to_string(),
            });
        }

        let perms_json = serde_json::to_string(&next_perms)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE shop_memberships SET role_id = ?, role_preset = ?, custom_permissions_json = ?, is_active = ?, allowed_shift_start_ist = ?, allowed_shift_end_ist = ?, token_version = token_version + 1, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    opt_role_id(&next_role_id),
                    next_preset.as_str().into(),
                    perms_json.into(),
                    next_active.into(),
                    opt_hour(next_start),
                    opt_hour(next_end),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    membership_id.into(),
                    req.expected_version.into(),
                ],
            )],
            OutboxMutation::named(
                "user.membership.updated",
                serde_json::json!({ "membership_id": membership_id }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Concurrent membership update detected".to_string(),
            });
        }

        Ok(ShopMembershipDto {
            id: cur.id,
            shop_id: cur.shop_id,
            user_id: cur.user_id,
            role_id: next_role_id,
            role_preset: next_preset,
            permissions: next_perms,
            is_owner: cur.is_owner,
            is_active: next_active,
            token_version: cur.token_version + 1,
            allowed_shift_start_ist: next_start,
            allowed_shift_end_ist: next_end,
            version: req.expected_version + 1,
            created_at_ms: cur.created_at_ms,
            updated_at_ms: now_ms,
        })
    }

    pub async fn panic_revoke_member(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "user", "delete")?;
        let cur = Self::retrieve_membership(store, ctx, membership_id).await?;
        if cur.is_owner {
            return Err(EngineError::Forbidden {
                resource: "user_membership".to_string(),
                operation: "cannot_revoke_owner".to_string(),
            });
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE shop_memberships SET is_active = 0, token_version = token_version + 1, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND is_owner = 0 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), membership_id.into()],
            )],
            OutboxMutation::named(
                "user.membership.revoked",
                serde_json::json!({ "membership_id": membership_id, "user_id": cur.user_id }),
            ),
            now_ms,
        )
        .await?;
        Ok(cur.token_version + 1)
    }

    pub async fn remove_membership(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "user", "delete")?;
        let cur = Self::retrieve_membership(store, ctx, membership_id).await?;
        if cur.is_owner {
            return Err(EngineError::Forbidden {
                resource: "user_membership".to_string(),
                operation: "cannot_remove_owner".to_string(),
            });
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE shop_memberships SET is_active = 0, deleted_at_ms = ?, updated_at_ms = ?, token_version = token_version + 1, version = version + 1
                 WHERE shop_id = ? AND id = ? AND is_owner = 0 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), membership_id.into()],
            )],
            OutboxMutation::named(
                "user.membership.removed",
                serde_json::json!({ "membership_id": membership_id, "user_id": cur.user_id }),
            ),
            now_ms,
        )
        .await
        .map(|_| ())
    }

    pub async fn transfer_ownership(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: TransferOwnershipInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "user_membership", "transfer_ownership")?;
        let target = Self::retrieve_membership(store, ctx, &req.target_membership_id).await?;
        if !target.is_active {
            return Err(EngineError::Validation {
                code: "INACTIVE_OWNERSHIP_TARGET",
                message: "Cannot transfer ownership to an inactive staff member".to_string(),
            });
        }
        if target.is_owner {
            return Ok(());
        }
        let owner_perms = serde_json::to_string(&StaffRolePreset::Owner.default_permissions())
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE shop_memberships SET is_owner = 1, role_preset = 'owner', custom_permissions_json = ?, token_version = token_version + 1, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND is_active = 1 AND version = ? AND deleted_at_ms IS NULL",
                    vec![
                        owner_perms.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&target.id).into(),
                        target.version.into(),
                    ],
                ),
                SqlStmt::new(
                    "UPDATE shop_memberships SET is_owner = 0, role_preset = 'manager', token_version = token_version + 1, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id != ? AND is_owner = 1 AND deleted_at_ms IS NULL
                       AND EXISTS (SELECT 1 FROM shop_memberships t WHERE t.shop_id = ? AND t.id = ? AND t.is_owner = 1 AND t.deleted_at_ms IS NULL)",
                    vec![
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&target.id).into(),
                        (&ctx.shop_id).into(),
                        (&target.id).into(),
                    ],
                ),
            ],
            OutboxMutation::named(
                "user.ownership.transferred",
                serde_json::json!({
                    "new_owner_membership_id": target.id,
                    "new_owner_user_id": target.user_id
                }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Concurrent membership modification during ownership transfer".to_string(),
            });
        }
        Ok(())
    }
}
