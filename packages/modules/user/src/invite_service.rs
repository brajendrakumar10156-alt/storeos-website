//! Invite lifecycle for `storeos-user`: create, resend, list, retrieve, revoke, accept
//! (SHA-256 `token_hash` only, multi-store duplicate-member & anti-hijack protections).

use crate::models::{CreateInviteInput, InviteCreatedResult, ListPageFilter, UserInviteDto};
use crate::repository::{opt_role_id, UserRepository};
use crate::validators::{
    encode_safe_metadata, normalize_email, normalize_pagination, resolve_role_permissions,
    validate_invite_ttl,
};
use storeos_kernel::db::{OutboxEventRecord, SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::random_hex;
use storeos_kernel::security::hmac::{sha256_hex, verify_sha256_token_hex};
use storeos_kernel::types::{
    Actor, EngineError, OutboxEventId, PageSize, PaginatedResponse, RequestContext, SecretString,
    UserInviteId,
};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

pub struct InviteService;

impl InviteService {
    pub async fn create_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateInviteInput,
        now_ms: i64,
    ) -> Result<InviteCreatedResult, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "create")?;
        let email = normalize_email(&req.email)?;
        let perms = resolve_role_permissions(ctx, req.role_preset, &req.custom_permissions, false)?;
        let ttl_ms = validate_invite_ttl(req.ttl_ms)?;
        let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
        let meta_json = encode_safe_metadata(&req.metadata)?;

        // Multi-store rule: existing global user can join OTHER stores,
        // but reject if already a member of THIS `shop_id`.
        if let Some(existing_user) = UserRepository::find_user_by_email(store, &email).await?
            && UserRepository::find_membership_by_shop_user(store, &ctx.shop_id, &existing_user.id)
                .await?
                .is_some()
        {
            return Err(EngineError::Conflict {
                message: format!("Email '{email}' is already a member of this store"),
            });
        }
        if store
            .query_one_opt(
                "SELECT id FROM user_invites
                 WHERE shop_id = ? AND email = ? AND deleted_at_ms IS NULL AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), email.clone().into()],
            )
            .await?
            .is_some()
        {
            return Err(EngineError::Conflict {
                message: format!("A pending invite already exists for '{email}'"),
            });
        }

        let raw_token = SecretString::new(random_hex(32)?);
        let token_hash = sha256_hex(raw_token.expose_secret().trim().as_bytes());
        let perms_json =
            serde_json::to_string(&perms).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let invited_by = actor_label(&ctx.actor);
        let invite_id = UserInviteId::new();

        let created_outbox = OutboxEventRecord::try_new(
            OutboxEventId::new(),
            ctx.shop_id.clone(),
            "user.invite.created",
            &serde_json::json!({ "invite_id": invite_id, "shop_id": ctx.shop_id, "email": email }),
            ctx.event_group_id.clone(),
            now_ms,
        )?;
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "INSERT INTO user_invites (id, shop_id, email, role_id, role_preset, permissions_json, token_hash, invited_by, expires_at_ms, accepted_at_ms, revoked_at_ms, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?, ?, NULL)",
                    vec![
                        (&invite_id).into(),
                        (&ctx.shop_id).into(),
                        email.clone().into(),
                        opt_role_id(&req.role_id),
                        req.role_preset.as_str().into(),
                        perms_json.into(),
                        token_hash.into(),
                        invited_by.clone().into(),
                        expires_at_ms.into(),
                        meta_json.into(),
                        now_ms.into(),
                        now_ms.into(),
                    ],
                ),
                created_outbox.into_insert_stmt(),
            ],
            OutboxMutation::named(
                "user.invite.token_generated",
                serde_json::json!({ "invite_id": invite_id, "shop_id": ctx.shop_id, "expires_at_ms": expires_at_ms }),
            ),
            now_ms,
        )
        .await?;

        Ok(InviteCreatedResult {
            invite: UserInviteDto {
                id: invite_id,
                shop_id: ctx.shop_id.clone(),
                email,
                role_id: req.role_id,
                role_preset: req.role_preset,
                permissions: perms,
                invited_by,
                accepted_at_ms: None,
                expires_at_ms,
                metadata: req.metadata,
                created_at_ms: now_ms,
            },
            raw_token,
        })
    }

    pub async fn resend_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        invite_id: &UserInviteId,
        ttl_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<InviteCreatedResult, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "update")?;
        let current = UserRepository::find_pending_invite_by_id(store, &ctx.shop_id, invite_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "user_invite".to_string(),
                id: invite_id.to_string(),
            })?;
        let ttl = validate_invite_ttl(ttl_ms)?;
        let expires_at_ms = now_ms.checked_add(ttl).ok_or(EngineError::MathOverflow)?;
        let raw_token = SecretString::new(random_hex(32)?);
        let token_hash = sha256_hex(raw_token.expose_secret().trim().as_bytes());

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE user_invites SET token_hash = ?, expires_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL AND deleted_at_ms IS NULL",
                vec![
                    token_hash.into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    invite_id.into(),
                ],
            )],
            OutboxMutation::named(
                "user.invite.token_generated",
                serde_json::json!({ "invite_id": invite_id, "expires_at_ms": expires_at_ms }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "user_invite".to_string(),
                id: invite_id.to_string(),
            });
        }

        let mut updated = current;
        updated.expires_at_ms = expires_at_ms;
        Ok(InviteCreatedResult {
            invite: updated,
            raw_token,
        })
    }

    pub async fn list_invites(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<Vec<UserInviteDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        let (limit, offset) = normalize_pagination(filter.take, filter.skip)?;
        UserRepository::list_pending_invites(store, &ctx.shop_id, limit, offset).await
    }

    pub async fn list_and_count_invites(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<PaginatedResponse<UserInviteDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        let (limit, offset) = normalize_pagination(filter.take, filter.skip)?;
        let page = match filter.take {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let items = UserRepository::list_pending_invites(store, &ctx.shop_id, limit, offset).await?;
        let count = UserRepository::count_pending_invites(store, &ctx.shop_id).await?;
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn retrieve_invite(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        invite_id: &UserInviteId,
    ) -> Result<UserInviteDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        UserRepository::find_pending_invite_by_id(store, &ctx.shop_id, invite_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "user_invite".to_string(),
                id: invite_id.to_string(),
            })
    }

    /// Validates an opaque invite secret cleanly without consuming it (invite preview helper).
    pub async fn validate_invite_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_token: &SecretString,
        now_ms: i64,
    ) -> Result<UserInviteDto, EngineError> {
        let raw_trimmed = raw_token.expose_secret().trim();
        if raw_trimmed.is_empty() {
            return Err(EngineError::Unauthorized("Invite token is required".into()));
        }
        let lookup_hash = sha256_hex(raw_trimmed.as_bytes());
        let (invite, stored_hash, revoked_at_ms) =
            UserRepository::find_invite_by_hash(store, &lookup_hash)
                .await?
                .ok_or_else(|| EngineError::Unauthorized("Invalid invite token".into()))?;
        verify_sha256_token_hex(raw_trimmed, &stored_hash)?;
        if invite.shop_id != ctx.shop_id {
            return Err(EngineError::Forbidden {
                resource: "user_invite".to_string(),
                operation: "cross_tenant_invite".to_string(),
            });
        }
        if revoked_at_ms.is_some() || invite.accepted_at_ms.is_some() {
            return Err(EngineError::Conflict {
                message: "Invite has already been accepted or revoked".to_string(),
            });
        }
        if now_ms > invite.expires_at_ms {
            return Err(EngineError::Unauthorized("Invite token has expired".into()));
        }
        Ok(invite)
    }

    pub async fn revoke_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        invite_id: &UserInviteId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "delete")?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE user_invites SET revoked_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), invite_id.into()],
            )],
            OutboxMutation::named(
                "user.invite.revoked",
                serde_json::json!({ "invite_id": invite_id }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "user_invite".to_string(),
                id: invite_id.to_string(),
            });
        }
        Ok(())
    }
}

pub(crate) fn actor_label(actor: &Actor) -> String {
    match actor {
        Actor::PlatformAdmin { user_id } | Actor::MerchantMember { user_id, .. } => {
            user_id.to_string()
        }
        Actor::SecretApiKey { key_id, .. } => key_id.to_string(),
        Actor::SystemJob { job_name, .. } => job_name.clone(),
        Actor::PublishableStorefront { key_id, .. } => key_id.to_string(),
        Actor::WebhookVerifier { provider, .. } => format!("webhook:{provider}"),
        Actor::Rider { rider_id, .. } => format!("rider:{rider_id}"),
    }
}
