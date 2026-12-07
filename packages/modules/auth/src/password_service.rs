//! Email/password provider (`emailpass`): constant-time dummy verification, brute-force lockout,
//! unclaimed-identity registration retry guard, and step-up password checks.

use crate::identity_service::{
    has_actor_association, is_actor_association_required, AuthIdentityService,
    CreateAuthIdentityInput, CreateProviderIdentityInput,
};
use crate::models::{AuthIdentityDto, AuthModulePolicyConfig, ProviderIdentityDto, TenantScope};
use crate::password_reset_service::PasswordResetService;
use crate::repository::AuthRepository;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{
    hash_password_with_profile, validate_strong_password, verify_password_stretched,
    PasswordKdfProfile,
};
use storeos_kernel::types::{
    AuthIdentityId, AuthPasswordResetTokenId, EngineError, RequestContext, SecretString, UserId,
};
use storeos_mod_common::{commit_with_outbox, require_non_empty, validate_email_basic, OutboxMutation};

const LOCKOUT_AFTER_FAILS: i64 = 5;
const LOCKOUT_DURATION_MS: i64 = 15 * 60 * 1_000;
const DUMMY_PASSWORD_HASH: &str =
    "pbkdf2_sha256_v1$4096$0102030405060708090a0b0c0d0e0f10$c5368775a8d1a8d4023d3aa19aa9b215d855913fb51783c99f2213db81859d9e";
const DUMMY_ARGON2ID_EDGE_HASH: &str =
    "$argon2id$v=19$m=4096,t=1,p=1$AQIDBAUGBwgJCgsMDQ4PEA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const DUMMY_ARGON2ID_STANDARD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$AQIDBAUGBwgJCgsMDQ4PEA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

pub(crate) fn validate_and_hash_policy_password(
    policy: &AuthModulePolicyConfig,
    password: &SecretString,
) -> Result<String, EngineError> {
    validate_strong_password(
        password,
        policy.min_password_length,
        policy.max_password_length,
        policy.require_strong_password,
    )?;
    hash_password_with_profile(password, policy.password_kdf)
}

fn dummy_verify_for_profile(profile: PasswordKdfProfile, password: &SecretString) {
    let dummy = match profile {
        PasswordKdfProfile::Argon2idEdge => DUMMY_ARGON2ID_EDGE_HASH,
        PasswordKdfProfile::Argon2idStandard => DUMMY_ARGON2ID_STANDARD_HASH,
        PasswordKdfProfile::Pbkdf2Sha256 => DUMMY_PASSWORD_HASH,
    };
    let _ = verify_password_stretched(password, dummy);
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneratedResetToken {
    pub jti: AuthPasswordResetTokenId,
    pub entity_id: String,
    pub actor_type: String,
    pub token: SecretString,
    pub expires_at_ms: i64,
}

pub struct PasswordAuthService;

impl PasswordAuthService {
    /// Registers an `emailpass` identity safely (supports idempotent unclaimed retry if password matches).
    #[allow(clippy::too_many_arguments)]
    pub async fn register_emailpass(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: TenantScope,
        email_raw: &str,
        password: &SecretString,
        user_metadata: Map<String, Value>,
        now_ms: i64,
    ) -> Result<AuthIdentityDto, EngineError> {
        let email = validate_email_basic(email_raw, "INVALID_AUTH_EMAIL")?;
        if let Some(existing_pi) =
            AuthRepository::find_provider_identity(store, &scope, "emailpass", &email, false)
                .await?
        {
            if let Some(locked) = existing_pi.locked_until_ms
                && locked > now_ms
            {
                let retry_after_secs = u64::try_from((locked - now_ms) / 1_000).unwrap_or(60).max(1);
                return Err(EngineError::RateLimited { retry_after_secs });
            }
            let auth_identity =
                AuthIdentityService::retrieve_auth_identity(store, &existing_pi.auth_identity_id)
                    .await?;
            let pw_ok = verify_provider_password(&existing_pi, password).is_ok();
            if auth_identity.app_metadata.is_empty() && pw_ok {
                return Ok(auth_identity);
            }
            return Err(EngineError::Conflict {
                message: "Identity with email already exists".to_string(),
            });
        }

        let pw_hash = validate_and_hash_policy_password(policy, password)?;
        let mut prov_meta = Map::new();
        prov_meta.insert("password".to_string(), Value::String(pw_hash));
        let mut safe_user_meta = user_metadata;
        safe_user_meta.insert("email".to_string(), Value::String(email.clone()));

        AuthIdentityService::create_auth_identity(
            store,
            sink,
            ctx,
            CreateAuthIdentityInput {
                app_metadata: Map::new(),
                provider_identities: vec![CreateProviderIdentityInput {
                    tenant_scope: Some(scope),
                    provider: "emailpass".to_string(),
                    entity_id: email,
                    user_metadata: safe_user_meta,
                    provider_metadata: prov_meta,
                    is_email_verified: false,
                    is_phone_verified: false,
                }],
            },
            now_ms,
        )
        .await
    }

    /// Authenticates `emailpass` with constant-time dummy hashing on unknown email & brute-force lockout.
    #[allow(clippy::too_many_arguments)]
    pub async fn authenticate_emailpass(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        actor_type: &str,
        email_raw: &str,
        password: &SecretString,
        now_ms: i64,
    ) -> Result<AuthIdentityDto, EngineError> {
        let email = validate_email_basic(email_raw, "INVALID_AUTH_EMAIL")?;
        let Some(pi) =
            AuthRepository::find_provider_identity(store, scope, "emailpass", &email, false)
                .await?
        else {
            dummy_verify_for_profile(policy.password_kdf, password);
            return Err(EngineError::Unauthorized("Invalid email or password".to_string()));
        };

        if let Some(locked_until) = pi.locked_until_ms
            && locked_until > now_ms
        {
            dummy_verify_for_profile(policy.password_kdf, password);
            let retry_after_secs =
                u64::try_from((locked_until - now_ms) / 1_000).unwrap_or(60).max(1);
            return Err(EngineError::RateLimited { retry_after_secs });
        }

        if verify_provider_password(&pi, password).is_err() {
            let next_fails = pi.failed_attempts.saturating_add(1);
            let lock_until_candidate = now_ms.saturating_add(LOCKOUT_DURATION_MS);
            let event_name = if next_fails >= LOCKOUT_AFTER_FAILS {
                "auth.login.locked_out"
            } else {
                "auth.login.failed"
            };
            commit_with_outbox(
                store,
                sink,
                ctx,
                vec![SqlStmt::new(
                    "UPDATE provider_identities
                     SET failed_attempts = failed_attempts + 1,
                         locked_until_ms = CASE WHEN failed_attempts + 1 >= ? THEN ? ELSE locked_until_ms END,
                         updated_at_ms = ?
                     WHERE id = ? AND deleted_at_ms IS NULL",
                    vec![
                        LOCKOUT_AFTER_FAILS.into(),
                        lock_until_candidate.into(),
                        now_ms.into(),
                        (&pi.id).into(),
                    ],
                )],
                OutboxMutation::named(
                    event_name,
                    serde_json::json!({ "provider_identity_id": pi.id, "attempts": next_fails }),
                ),
                now_ms,
            )
            .await?;
            return Err(EngineError::Unauthorized("Invalid email or password".to_string()));
        }

        let auth_identity =
            AuthIdentityService::retrieve_auth_identity(store, &pi.auth_identity_id).await?;
        if is_actor_association_required(policy, "emailpass")
            && !has_actor_association(&auth_identity, actor_type)
        {
            return Err(EngineError::Unauthorized("Authentication failed".to_string()));
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE provider_identities
                 SET failed_attempts = 0, locked_until_ms = NULL, last_login_at_ms = ?, updated_at_ms = ?
                 WHERE id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&pi.id).into()],
            )],
            OutboxMutation::named(
                "auth.login.succeeded",
                serde_json::json!({ "auth_identity_id": auth_identity.id, "provider": "emailpass" }),
            ),
            now_ms,
        )
        .await?;

        AuthIdentityService::retrieve_auth_identity(store, &auth_identity.id).await
    }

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
        PasswordResetService::create_password_reset_token(
            store,
            sink,
            ctx,
            scope,
            provider,
            entity_id_raw,
            actor_type,
            jwt_secret,
            ttl_secs,
            metadata,
            now_ms,
        )
        .await
    }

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
        PasswordResetService::complete_password_reset(
            store,
            sink,
            ctx,
            policy,
            scope,
            reset_jwt,
            jwt_secret,
            provider,
            new_password,
            now_ms,
        )
        .await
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
        PasswordResetService::update_own_password(
            store,
            sink,
            ctx,
            policy,
            scope,
            auth_identity_id,
            current_password,
            new_password,
            now_ms,
        )
        .await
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
        PasswordResetService::admin_reset_staff_password(
            store,
            sink,
            ctx,
            policy,
            target_user_id,
            new_password,
            now_ms,
        )
        .await
    }

    pub fn verify_step_up_password(
        pi: &ProviderIdentityDto,
        password: &SecretString,
    ) -> Result<(), EngineError> {
        let _ = require_non_empty(password.expose_secret(), "INVALID_PASSWORD", "Password", 128)?;
        verify_provider_password(pi, password)
    }

    pub fn get_credentials_updated_at_ms(pi: &ProviderIdentityDto) -> Option<i64> {
        pi.password_updated_at_ms
    }
}

pub(crate) fn verify_provider_password(
    pi: &ProviderIdentityDto,
    password: &SecretString,
) -> Result<(), EngineError> {
    let Some(stored_hash) = pi.provider_metadata.get("password").and_then(Value::as_str) else {
        let _ = verify_password_stretched(password, DUMMY_PASSWORD_HASH);
        return Err(EngineError::Unauthorized("Invalid email or password".to_string()));
    };
    verify_password_stretched(password, stored_hash)
}
