//! Password reset workflows (`purpose="reset"` HS256 JWTs + single-active token invariant),
//! authenticated `update_own_password`, and owner/admin `admin_reset_staff_password`.

use crate::identity_service::{encode_safe_map, AuthIdentityService};
use crate::jwt::{sign_hs256_jwt, verify_hs256_jwt, AuthJwtClaims};
use crate::models::{AuthIdentityDto, AuthModulePolicyConfig, TenantScope};
use crate::password_service::{
    validate_and_hash_policy_password, verify_provider_password, GeneratedResetToken,
};
use crate::repository::AuthRepository;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    Actor, AuthIdentityId, AuthPasswordResetTokenId, EngineError, RequestContext, SecretString,
    ShopId, UserId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_write, row_bool, row_i64, row_opt_str,
    row_str, row_typed_id, validate_email_basic, OutboxMutation,
};

pub struct PasswordResetService;

impl PasswordResetService {
    /// Generates a single-use `purpose="reset"` HS256 JWT and invalidates any earlier reset tokens.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_password_reset_token(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        scope: &TenantScope,
        provider: &str,
        entity_id_raw: &str,
        actor_type: &str,
        jwt_secret: &SecretString,
        ttl_secs: u64,
        metadata: Map<String, Value>,
        now_ms: i64,
    ) -> Result<Option<GeneratedResetToken>, EngineError> {
        let entity_id = validate_email_basic(entity_id_raw, "INVALID_AUTH_EMAIL")?;
        let clean_provider = provider.trim().to_ascii_lowercase();
        let Some(pi) =
            AuthRepository::find_provider_identity(store, scope, &clean_provider, &entity_id, false)
                .await?
        else {
            return Ok(None);
        };
        let auth_identity =
            AuthIdentityService::retrieve_auth_identity(store, &pi.auth_identity_id).await?;
        let ttl = ttl_secs.clamp(60, 86_400);
        let ttl_i64 = i64::try_from(ttl).map_err(|_| EngineError::MathOverflow)?;
        let expires_at_ms = now_ms
            .checked_add(ttl_i64.saturating_mul(1_000))
            .ok_or(EngineError::MathOverflow)?;
        let jti = AuthPasswordResetTokenId::new();
        let token_hash = sha256_hex(jti.as_str().as_bytes());

        let stmts = vec![
            SqlStmt::new(
                "UPDATE auth_password_reset_tokens
                 SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE provider_identity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&pi.id).into()],
            ),
            SqlStmt::new(
                "INSERT INTO auth_password_reset_tokens
                 (id, tenant_scope, auth_identity_id, provider_identity_id, provider, entity_id,
                  token_hash, expires_at_ms, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&jti).into(),
                    scope.as_db_str().into(),
                    (&pi.auth_identity_id).into(),
                    (&pi.id).into(),
                    clean_provider.clone().into(),
                    entity_id.clone().into(),
                    token_hash.into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ),
        ];

        let now_secs = now_ms.div_euclid(1_000);
        let mut claims_user_meta = pi.user_metadata.clone();
        if !metadata.is_empty() {
            let safe_extra = Value::Object(metadata);
            storeos_kernel::types::reject_pci_or_bank_json(&safe_extra)?;
            claims_user_meta.insert("reset_metadata".to_string(), safe_extra);
        }
        let claims = AuthJwtClaims {
            actor_id: auth_identity
                .app_metadata
                .get(&format!("{}_id", actor_type.trim().to_ascii_lowercase()))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            actor_type: actor_type.trim().to_ascii_lowercase(),
            auth_identity_id: auth_identity.id.clone(),
            auth_provider: Some(clean_provider.clone()),
            shop_id: match scope {
                TenantScope::Global => None,
                TenantScope::Shop(id) => Some(id.clone()),
            },
            token_version: 1,
            mfa_enabled: false,
            mfa_challenge_completed_at: None,
            app_metadata: auth_identity.app_metadata.clone(),
            user_metadata: claims_user_meta,
            purpose: Some("reset".to_string()),
            jti: Some(jti.to_string()),
            entity_id: Some(entity_id.clone()),
            iat: now_secs,
            exp: now_secs.saturating_add(ttl_i64),
        };
        let signed = sign_hs256_jwt(&claims, jwt_secret)?;
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.password_reset.requested",
                serde_json::json!({ "entity_id": entity_id, "provider": clean_provider }),
            ),
            now_ms,
        )
        .await?;

        Ok(Some(GeneratedResetToken {
            jti,
            entity_id,
            actor_type: actor_type.trim().to_ascii_lowercase(),
            token: signed,
            expires_at_ms,
        }))
    }

    /// Consumes a single-use reset JWT BEFORE mutating the password hash and invalidating sessions.
    #[allow(clippy::too_many_arguments)]
    pub async fn complete_password_reset(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        reset_jwt: &SecretString,
        jwt_secret: &SecretString,
        provider: &str,
        new_password: &SecretString,
        now_ms: i64,
    ) -> Result<AuthIdentityDto, EngineError> {
        let claims = verify_hs256_jwt(reset_jwt, jwt_secret, now_ms)?;
        if claims.purpose.as_deref() != Some("reset") {
            return Err(EngineError::Unauthorized("Invalid token".to_string()));
        }
        let jti = claims
            .jti
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| EngineError::Unauthorized("Invalid token".to_string()))?;
        let entity_id = claims
            .entity_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| EngineError::Unauthorized("Invalid token".to_string()))?;
        let clean_provider = provider.trim().to_ascii_lowercase();
        if claims.auth_provider.as_deref() != Some(clean_provider.as_str()) {
            return Err(EngineError::Unauthorized("Invalid token".to_string()));
        }

        let new_hash = validate_and_hash_policy_password(policy, new_password)?;
        let token_hash = sha256_hex(jti.trim().as_bytes());
        let consume = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE auth_password_reset_tokens
                 SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE token_hash = ? AND tenant_scope = ? AND provider = ? AND entity_id = ?
                   AND deleted_at_ms IS NULL AND expires_at_ms > ?
                 RETURNING auth_identity_id, provider_identity_id",
                vec![
                    now_ms.into(),
                    now_ms.into(),
                    token_hash.into(),
                    scope.as_db_str().into(),
                    clean_provider.into(),
                    entity_id.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        let consumed_row = consume
            .first()
            .and_then(|r| r.rows.first())
            .ok_or_else(|| EngineError::Unauthorized("Invalid or expired reset token".to_string()))?;
        let auth_id: AuthIdentityId = row_typed_id(consumed_row, "auth_identity_id")?;
        let pi_id = row_typed_id::<storeos_kernel::types::ids::ProviderIdentityTag>(
            consumed_row,
            "provider_identity_id",
        )?;

        let pi = AuthRepository::find_provider_identity_by_id(store, &pi_id, false)
            .await?
            .ok_or_else(|| EngineError::Unauthorized("Provider identity missing".to_string()))?;
        let mut next_prov_meta = pi.provider_metadata.clone();
        next_prov_meta.insert("password".to_string(), Value::String(new_hash));
        let prov_json = encode_safe_map(&next_prov_meta)?;

        let mut stmts = vec![SqlStmt::new(
            "UPDATE provider_identities
             SET provider_metadata_json = ?, password_updated_at_ms = ?,
                 failed_attempts = 0, locked_until_ms = NULL, updated_at_ms = ?
             WHERE id = ? AND deleted_at_ms IS NULL",
            vec![prov_json.into(), now_ms.into(), now_ms.into(), (&pi_id).into()],
        )];
        if let TenantScope::Shop(ref shop_id) = *scope
            && !claims.actor_id.is_empty()
        {
            stmts.push(bump_token_version_stmt(
                shop_id,
                &claims.actor_id,
                &claims.actor_type,
                now_ms,
            ));
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.password_reset.completed",
                serde_json::json!({ "auth_identity_id": auth_id }),
            ),
            now_ms,
        )
        .await?;

        AuthIdentityService::retrieve_auth_identity(store, &auth_id).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_own_password(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        auth_identity_id: &AuthIdentityId,
        current_password: &SecretString,
        new_password: &SecretString,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        let actor_uid = match &ctx.actor {
            Actor::MerchantMember { user_id, .. } | Actor::PlatformAdmin { user_id } => {
                Some((user_id.to_string(), "user"))
            }
            Actor::PublishableStorefront {
                customer_id: Some(cid), ..
            } => Some((cid.to_string(), "customer")),
            _ => None,
        };
        let auth_identity = AuthIdentityService::retrieve_auth_identity(store, auth_identity_id).await?;
        let pi = auth_identity
            .provider_identities
            .iter()
            .find(|p| p.provider == "emailpass" && &p.tenant_scope == scope)
            .ok_or_else(|| {
                EngineError::Unauthorized("Password credential is not configured".to_string())
            })?;
        verify_provider_password(pi, current_password)?;
        let new_hash = validate_and_hash_policy_password(policy, new_password)?;
        let mut next_prov_meta = pi.provider_metadata.clone();
        next_prov_meta.insert("password".to_string(), Value::String(new_hash));
        let prov_json = encode_safe_map(&next_prov_meta)?;

        let mut stmts = vec![SqlStmt::new(
            "UPDATE provider_identities
             SET provider_metadata_json = ?, password_updated_at_ms = ?, updated_at_ms = ?
             WHERE id = ? AND deleted_at_ms IS NULL",
            vec![prov_json.into(), now_ms.into(), now_ms.into(), (&pi.id).into()],
        )];
        if let Some((sid, skind)) = actor_uid {
            stmts.push(bump_token_version_stmt(&ctx.shop_id, &sid, skind, now_ms));
            if skind == "user" {
                stmts.push(SqlStmt::new(
                    "UPDATE shop_memberships SET token_version = token_version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), sid.into()],
                ));
            }
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.password.changed",
                serde_json::json!({ "auth_identity_id": auth_identity_id }),
            ),
            now_ms,
        )
        .await?;
        Ok(())
    }

    pub async fn admin_reset_staff_password(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        target_user_id: &UserId,
        new_password: &SecretString,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "update")?;
        let target_row = store
            .query_one_opt(
                "SELECT role_preset, is_owner FROM shop_memberships
                 WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), target_user_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "shop_membership".to_string(),
                id: target_user_id.to_string(),
            })?;
        if row_bool(&target_row, "is_owner")?
            || matches!(
                row_opt_str(&target_row, "role_preset").as_deref(),
                Some("owner" | "manager")
            )
        {
            guard_owner_or_admin(ctx, &ctx.shop_id, "user", "update")?;
        }
        if !matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
            let other_cnt = store
                .query_one_opt(
                    "SELECT COUNT(*) AS cnt FROM shop_memberships
                     WHERE user_id = ? AND shop_id != ? AND is_active = 1 AND deleted_at_ms IS NULL",
                    vec![target_user_id.into(), (&ctx.shop_id).into()],
                )
                .await?
                .map(|r| row_i64(&r, "cnt"))
                .transpose()?
                .unwrap_or(0);
            if other_cnt > 0 {
                return Err(EngineError::Forbidden {
                    resource: "user".to_string(),
                    operation: "multi_store_global_password_reset_blocked".to_string(),
                });
            }
        }
        let user_row = store
            .query_one_opt(
                "SELECT email FROM users WHERE id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![target_user_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "user".to_string(),
                id: target_user_id.to_string(),
            })?;
        let email = row_str(&user_row, "email")?;
        let pi = AuthRepository::find_provider_identity(
            store,
            &TenantScope::Global,
            "emailpass",
            &email,
            false,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "provider_identity".to_string(),
            id: email,
        })?;
        let new_hash = validate_and_hash_policy_password(policy, new_password)?;
        let mut next_prov_meta = pi.provider_metadata.clone();
        next_prov_meta.insert("password".to_string(), Value::String(new_hash));
        let prov_json = encode_safe_map(&next_prov_meta)?;

        let uid_str = target_user_id.to_string();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE provider_identities
                     SET provider_metadata_json = ?, password_updated_at_ms = ?,
                         failed_attempts = 0, locked_until_ms = NULL, updated_at_ms = ?
                     WHERE id = ? AND deleted_at_ms IS NULL",
                    vec![prov_json.into(), now_ms.into(), now_ms.into(), (&pi.id).into()],
                ),
                SqlStmt::new(
                    "UPDATE shop_memberships SET token_version = token_version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), uid_str.clone().into()],
                ),
                bump_token_version_stmt(&ctx.shop_id, &uid_str, "user", now_ms),
            ],
            OutboxMutation::named(
                "staff.password.admin_reset",
                serde_json::json!({ "shop_id": ctx.shop_id, "user_id": target_user_id }),
            ),
            now_ms,
        )
        .await?;
        Ok(())
    }
}

fn bump_token_version_stmt(
    shop_id: &ShopId,
    subject_id: &str,
    subject_kind: &str,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO auth_token_versions (shop_id, subject_id, subject_kind, token_version, updated_at_ms)
         VALUES (?, ?, ?, 2, ?)
         ON CONFLICT(shop_id, subject_id, subject_kind)
         DO UPDATE SET token_version = auth_token_versions.token_version + 1, updated_at_ms = excluded.updated_at_ms",
        vec![shop_id.into(), subject_id.into(), subject_kind.into(), now_ms.into()],
    )
}
