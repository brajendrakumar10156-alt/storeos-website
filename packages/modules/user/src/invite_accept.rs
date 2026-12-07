//! Invite acceptance workflow for `storeos-user` (anti-hijack & multi-store membership).

use crate::invite_service::InviteService;
use crate::models::{AcceptInviteInput, ShopMembershipDto, UserDto};
use crate::repository::{opt_role_id, opt_text, UserRepository};
use crate::validators::{sanitize_opt_name, validate_ist_shift_hours};
use serde_json::Map;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::hmac::{sha256_hex, verify_sha256_token_hex};
use storeos_kernel::types::{EngineError, RequestContext, ShopMembershipId, UserId};
use storeos_mod_common::{commit_with_outbox, OutboxMutation};

impl InviteService {
    pub async fn accept_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AcceptInviteInput,
        now_ms: i64,
    ) -> Result<(UserDto, ShopMembershipDto), EngineError> {
        validate_ist_shift_hours(req.allowed_shift_start_ist, req.allowed_shift_end_ist)?;
        let raw_trimmed = req.raw_token.expose_secret().trim();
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

        // Enforce anti-hijack match between invite email and authenticated caller.
        let existing_user = UserRepository::find_user_by_email(store, &invite.email).await?;
        let (user_dto, is_new_user) = match (req.caller_user_id, existing_user) {
            (None, Some(_)) => {
                return Err(EngineError::Conflict {
                    message: "User account already exists; sign in first before accepting store invite".to_string(),
                });
            }
            (Some(uid), Some(u)) if u.id == uid && u.email == invite.email => (u, false),
            (Some(_), _) => {
                return Err(EngineError::Forbidden {
                    resource: "user_invite".to_string(),
                    operation: "invite_email_mismatch".to_string(),
                });
            }
            (None, None) => {
                let first_name = sanitize_opt_name(req.first_name.as_deref(), "First name")?;
                let last_name = sanitize_opt_name(req.last_name.as_deref(), "Last name")?;
                (
                    UserDto {
                        id: UserId::new(),
                        email: invite.email.clone(),
                        first_name,
                        last_name,
                        avatar_url: None,
                        metadata: Map::new(),
                        version: 1,
                        created_at_ms: now_ms,
                        updated_at_ms: now_ms,
                    },
                    true,
                )
            }
        };

        if UserRepository::find_membership_by_shop_user(store, &ctx.shop_id, &user_dto.id)
            .await?
            .is_some()
        {
            return Err(EngineError::Conflict {
                message: "User is already a member of this store".to_string(),
            });
        }

        let owner_count = UserRepository::count_shop_owners(store, &ctx.shop_id).await?;
        let is_owner =
            matches!(invite.role_preset, storeos_rbac::StaffRolePreset::Owner) && owner_count == 0;
        let membership_id = ShopMembershipId::new();
        let perms_json = serde_json::to_string(&invite.permissions)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = Vec::with_capacity(3);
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
                opt_role_id(&invite.role_id),
                invite.role_preset.as_str().into(),
                perms_json.into(),
                is_owner.into(),
                crate::repository::opt_hour(req.allowed_shift_start_ist),
                crate::repository::opt_hour(req.allowed_shift_end_ist),
                now_ms.into(),
                now_ms.into(),
            ],
        ));

        let invite_update_idx = stmts.len();
        stmts.push(SqlStmt::new(
            "UPDATE user_invites SET accepted_at_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&invite.id).into()],
        ));

        let results = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "user.invite.accepted",
                serde_json::json!({
                    "invite_id": invite.id,
                    "user_id": user_dto.id,
                    "membership_id": membership_id
                }),
            ),
            now_ms,
        )
        .await?;
        if results
            .get(invite_update_idx)
            .is_none_or(|r| r.rows_affected == 0)
        {
            return Err(EngineError::Conflict {
                message: "Invite was already accepted, revoked, or expired concurrently".to_string(),
            });
        }

        Ok((
            user_dto.clone(),
            ShopMembershipDto {
                id: membership_id,
                shop_id: ctx.shop_id.clone(),
                user_id: user_dto.id,
                role_id: invite.role_id,
                role_preset: invite.role_preset,
                permissions: invite.permissions,
                is_owner,
                is_active: true,
                token_version: 1,
                allowed_shift_start_ist: req.allowed_shift_start_ist,
                allowed_shift_end_ist: req.allowed_shift_end_ist,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            },
        ))
    }
}
