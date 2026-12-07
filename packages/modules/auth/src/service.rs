//! Top-level `AuthService` facade orchestrating authentication checks, token issuance,
//! session refresh (`token_version` + `shop_memberships` IST shift), and provider discovery.

use crate::identity_service::{
    has_actor_association, is_actor_association_required, is_auth_provider_allowed_for_actor,
    AuthIdentityService,
};
use crate::jwt::{
    format_iso8601_utc_ms, sign_hs256_jwt, validate_token_issued_after_credentials_update,
    verify_hs256_jwt, AuthJwtClaims,
};
use crate::mfa_service::{MfaService, VerifyMfaChallengeInput};
use crate::models::{
    AuthIdentityDto, AuthModulePolicyConfig, AuthProviderFlow, AuthProviderInfoDto,
    IssuedTokenResponse, LiveSessionClaimsView, TenantScope,
};
use crate::password_service::PasswordAuthService;
use crate::repository::AuthRepository;
use crate::verification_service::VerificationService;
use serde_json::{Map, Value};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{AuthIdentityId, EngineError, RequestContext, SecretString, ShopId, UserId};
use storeos_mod_common::require_non_empty;
use storeos_rbac::RbacService;

pub struct AuthService;

impl AuthService {
    /// Lists enabled authentication providers for an actor type respecting `auth_methods_per_actor`.
    pub async fn list_auth_providers(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        policy: &AuthModulePolicyConfig,
        actor_type: &str,
        include_cloud: bool,
    ) -> Result<Vec<AuthProviderInfoDto>, EngineError> {
        let mut catalog = vec![
            AuthProviderInfoDto {
                id: "emailpass".to_string(),
                identifier: "emailpass".to_string(),
                display_name: "Email/Password Authentication".to_string(),
                flow: AuthProviderFlow::Credentials,
            },
        ];

        let otp_enabled = store
            .query_one_opt(
                "SELECT id FROM otp_provider_configs WHERE shop_id = ? AND is_enabled = 1 LIMIT 1",
                vec![shop_id.into()],
            )
            .await?
            .is_some();
        if otp_enabled {
            catalog.push(AuthProviderInfoDto {
                id: "otp".to_string(),
                identifier: "otp".to_string(),
                display_name: "One-Time Passcode".to_string(),
                flow: AuthProviderFlow::Credentials,
            });
        }

        let oauth_rows = store
            .query_all(
                "SELECT provider FROM oauth_provider_configs WHERE shop_id = ? AND is_enabled = 1 ORDER BY provider ASC",
                vec![shop_id.into()],
            )
            .await?
            .rows;
        for row in &oauth_rows {
            if let Ok(prov) = storeos_mod_common::row_str(row, "provider") {
                let id = prov.trim().to_ascii_lowercase();
                if !catalog.iter().any(|p| p.id == id) {
                    catalog.push(AuthProviderInfoDto {
                        display_name: match id.as_str() {
                            "google" => "Google Authentication".to_string(),
                            "github" => "GitHub Authentication".to_string(),
                            "oidc" => "OpenID Connect".to_string(),
                            _ => id.clone(),
                        },
                        identifier: id.clone(),
                        id,
                        flow: AuthProviderFlow::Redirect,
                    });
                }
            }
        }
        if include_cloud && !catalog.iter().any(|p| p.id == "cloud") {
            catalog.push(AuthProviderInfoDto {
                id: "cloud".to_string(),
                identifier: "cloud".to_string(),
                display_name: "StoreOS Cloud Authentication".to_string(),
                flow: AuthProviderFlow::Redirect,
            });
        }

        Ok(catalog
            .into_iter()
            .filter(|p| is_auth_provider_allowed_for_actor(policy, actor_type, &p.id))
            .collect())
    }

    /// Runs `emailpass` login + actor allowlist + verification gate + MFA gate, issuing final or actorless JWT.
    #[allow(clippy::too_many_arguments)]
    pub async fn authenticate_emailpass_with_checks(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        actor_type: &str,
        email: &str,
        password: &SecretString,
        jwt_secret: &SecretString,
        now_ms: i64,
    ) -> Result<IssuedTokenResponse, EngineError> {
        let clean_actor = actor_type.trim().to_ascii_lowercase();
        if !is_auth_provider_allowed_for_actor(policy, &clean_actor, "emailpass") {
            return Err(EngineError::Forbidden {
                resource: "auth_provider".to_string(),
                operation: format!("actor_{clean_actor}_disallowed_emailpass"),
            });
        }

        let auth_identity = PasswordAuthService::authenticate_emailpass(
            store, sink, ctx, policy, scope, &clean_actor, email, password, now_ms,
        )
        .await?;

        Self::issue_token_with_checks(
            store,
            ctx,
            policy,
            scope,
            &auth_identity,
            &clean_actor,
            "emailpass",
            jwt_secret,
            None,
            now_ms,
        )
        .await
    }

    /// Runs verification & MFA checks for an authenticated identity and issues a scoped or actorless JWT.
    #[allow(clippy::too_many_arguments)]
    pub async fn issue_token_with_checks(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        auth_identity: &AuthIdentityDto,
        actor_type: &str,
        auth_provider: &str,
        jwt_secret: &SecretString,
        mfa_completed_at_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<IssuedTokenResponse, EngineError> {
        let clean_actor = actor_type.trim().to_ascii_lowercase();
        if is_actor_association_required(policy, auth_provider)
            && !has_actor_association(auth_identity, &clean_actor)
        {
            return Err(EngineError::Unauthorized("Authentication failed".to_string()));
        }

        let (requires_verification, verification) =
            VerificationService::validate_verification_requirement(
                store,
                policy,
                &clean_actor,
                auth_provider,
                auth_identity,
            )
            .await?;

        if requires_verification
            && verification.as_ref().is_none_or(|v| v.verified_at_ms.is_none())
        {
            let token = Self::sign_identity_jwt(
                store,
                policy,
                scope,
                auth_identity,
                &clean_actor,
                Some(auth_provider),
                true,
                None,
                None,
                jwt_secret,
                now_ms,
            )
            .await?;
            return Ok(IssuedTokenResponse {
                token: Some(token),
                location: None,
                mfa_required: false,
                mfa_challenge: None,
                verification_required: true,
                verification,
            });
        }

        if mfa_completed_at_ms.is_none()
            && let Some(challenge) = MfaService::apply_mfa_requirement(
                store,
                ctx,
                policy,
                auth_identity,
                Some(auth_provider),
                now_ms,
            )
            .await?
        {
            let token = Self::sign_identity_jwt(
                store,
                policy,
                scope,
                auth_identity,
                &clean_actor,
                Some(auth_provider),
                true,
                Some(true),
                None,
                jwt_secret,
                now_ms,
            )
            .await?;
            return Ok(IssuedTokenResponse {
                token: Some(token),
                location: None,
                mfa_required: true,
                mfa_challenge: Some(challenge),
                verification_required: false,
                verification: None,
            });
        }

        if let TenantScope::Shop(ref shop_id) = *scope
            && clean_actor == "user"
            && let Some(uid_str) = auth_identity
                .app_metadata
                .get("user_id")
                .and_then(Value::as_str)
            && let Ok(uid) = UserId::parse(uid_str)
        {
            ensure_active_staff_shift(store, shop_id, &uid, now_ms).await?;
        }

        let token = Self::sign_identity_jwt(
            store,
            policy,
            scope,
            auth_identity,
            &clean_actor,
            Some(auth_provider),
            false,
            None,
            mfa_completed_at_ms,
            jwt_secret,
            now_ms,
        )
        .await?;

        Ok(IssuedTokenResponse {
            token: Some(token),
            location: None,
            mfa_required: false,
            mfa_challenge: None,
            verification_required: false,
            verification: None,
        })
    }

    /// Verifies an MFA challenge using `LinearizableLock` and exchanges the actorless token for a full session JWT.
    #[allow(clippy::too_many_arguments)]
    pub async fn verify_mfa_challenge_and_issue_token(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        lock_store: &dyn LinearizableLock,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        bearer_jwt: &SecretString,
        jwt_secret: &SecretString,
        mfa_key: &SecretString,
        challenge_id: &str,
        method: &str,
        code: &SecretString,
        now_ms: i64,
    ) -> Result<SecretString, EngineError> {
        let claims = verify_hs256_jwt(bearer_jwt, jwt_secret, now_ms)?;
        if claims.purpose.is_some() {
            return Err(EngineError::Unauthorized(
                "Scoped purpose token cannot complete MFA session issuance".to_string(),
            ));
        }
        let auth_identity =
            AuthIdentityService::retrieve_auth_identity(store, &claims.auth_identity_id).await?;
        if let Some(ref auth_provider) = claims.auth_provider
            && let Some(pi) = auth_identity
                .provider_identities
                .iter()
                .find(|p| p.provider.eq_ignore_ascii_case(auth_provider))
        {
            validate_token_issued_after_credentials_update(
                claims.iat,
                pi.password_updated_at_ms,
            )?;
        }

        let challenge = MfaService::verify_challenge(
            store,
            sink,
            lock_store,
            ctx,
            policy,
            VerifyMfaChallengeInput {
                challenge_id: challenge_id.to_string(),
                auth_identity_id: claims.auth_identity_id.clone(),
                method: method.to_string(),
                code: code.clone(),
            },
            mfa_key,
            now_ms,
        )
        .await?;

        let provider = claims
            .auth_provider
            .as_deref()
            .or(challenge.auth_provider.as_deref())
            .unwrap_or("emailpass");
        let issued = Self::issue_token_with_checks(
            store,
            ctx,
            policy,
            scope,
            &auth_identity,
            &claims.actor_type,
            provider,
            jwt_secret,
            challenge.completed_at_ms.or(Some(now_ms)),
            now_ms,
        )
        .await?;
        issued
            .token
            .ok_or_else(|| EngineError::Unauthorized("MFA completed but token withheld".to_string()))
    }

    /// Refreshes a bearer/session JWT after enforcing credential-update timestamps, `token_version`,
    /// active shop membership, IST shift window, and completed MFA/verification requirements.
    pub async fn refresh_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        current_jwt: &SecretString,
        jwt_secret: &SecretString,
        now_ms: i64,
    ) -> Result<IssuedTokenResponse, EngineError> {
        let claims = verify_hs256_jwt(current_jwt, jwt_secret, now_ms)?;
        if claims.purpose.is_some() {
            return Err(EngineError::Unauthorized("Reset tokens cannot be refreshed".to_string()));
        }
        let auth_provider = claims
            .auth_provider
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                EngineError::Unauthorized("The auth provider is not set while refreshing token".to_string())
            })?;
        let auth_identity =
            AuthIdentityService::retrieve_auth_identity(store, &claims.auth_identity_id).await?;
        if let Some(pi) = auth_identity
            .provider_identities
            .iter()
            .find(|p| p.provider.eq_ignore_ascii_case(auth_provider))
        {
            validate_token_issued_after_credentials_update(claims.iat, pi.password_updated_at_ms)?;
        }

        if let TenantScope::Shop(ref shop_id) = *scope
            && !claims.actor_id.is_empty()
        {
            let live_ver = AuthRepository::get_live_token_version(
                store,
                shop_id,
                &claims.actor_id,
                &claims.actor_type,
            )
            .await?;
            if claims.token_version < live_ver {
                return Err(EngineError::Unauthorized(
                    "Session token revoked after password change or owner revoke".to_string(),
                ));
            }
            if claims.actor_type == "user"
                && let Ok(uid) = UserId::parse(&claims.actor_id)
            {
                ensure_active_staff_shift(store, shop_id, &uid, now_ms).await?;
            }
        }

        if !claims.actor_id.is_empty() {
            let mfa_completed = claims.mfa_challenge_completed_at.as_ref().map(|_| now_ms);
            let token = Self::sign_identity_jwt(
                store,
                policy,
                scope,
                &auth_identity,
                &claims.actor_type,
                Some(auth_provider),
                false,
                Some(claims.mfa_enabled),
                mfa_completed,
                jwt_secret,
                now_ms,
            )
            .await?;
            return Ok(IssuedTokenResponse {
                token: Some(token),
                location: None,
                mfa_required: false,
                mfa_challenge: None,
                verification_required: false,
                verification: None,
            });
        }

        // Actorless token refresh must confirm all MFA/verification gates are satisfied.
        let outcome = Self::issue_token_with_checks(
            store,
            ctx,
            policy,
            scope,
            &auth_identity,
            &claims.actor_type,
            auth_provider,
            jwt_secret,
            None,
            now_ms,
        )
        .await?;
        if outcome.mfa_required || outcome.verification_required {
            return Err(EngineError::Unauthorized(
                "Pending MFA or verification must complete before refreshing actor session"
                    .to_string(),
            ));
        }
        Ok(outcome)
    }

    pub async fn inspect_live_session(
        store: &dyn SqlStore,
        jwt: &SecretString,
        jwt_secret: &SecretString,
        now_ms: i64,
    ) -> Result<LiveSessionClaimsView, EngineError> {
        let claims = verify_hs256_jwt(jwt, jwt_secret, now_ms)?;
        if claims.purpose.is_some() {
            return Err(EngineError::Unauthorized(
                "Scoped purpose token cannot be used as live session".to_string(),
            ));
        }
        if let Some(ref shop_id) = claims.shop_id
            && !claims.actor_id.is_empty()
        {
            let live_version = AuthRepository::get_live_token_version(
                store,
                shop_id,
                &claims.actor_id,
                &claims.actor_type,
            )
            .await?;
            if claims.token_version < live_version {
                return Err(EngineError::Unauthorized(
                    "Session token has been revoked".to_string(),
                ));
            }
        }
        let permissions = if let Some(ref shop_id) = claims.shop_id
            && !claims.actor_id.is_empty()
            && claims.actor_type == "user"
            && let Ok(uid) = UserId::parse(&claims.actor_id)
        {
            ensure_active_staff_shift(store, shop_id, &uid, now_ms).await?;
            RbacService::load_actor_effective_permissions(
                store,
                shop_id,
                "user",
                &claims.actor_id,
                None,
            )
            .await?
        } else {
            vec![]
        };
        Ok(LiveSessionClaimsView {
            auth_identity_id: claims.auth_identity_id,
            actor_type: claims.actor_type,
            actor_id: (!claims.actor_id.is_empty()).then_some(claims.actor_id),
            shop_id: claims.shop_id,
            auth_provider: claims.auth_provider.unwrap_or_default(),
            permissions,
            token_version: claims.token_version,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn sign_identity_jwt(
        store: &dyn SqlStore,
        policy: &AuthModulePolicyConfig,
        scope: &TenantScope,
        auth_identity: &AuthIdentityDto,
        actor_type: &str,
        auth_provider: Option<&str>,
        actorless: bool,
        mfa_enabled_override: Option<bool>,
        mfa_completed_at_ms: Option<i64>,
        jwt_secret: &SecretString,
        now_ms: i64,
    ) -> Result<SecretString, EngineError> {
        let key = format!("{actor_type}_id");
        let actor_id = if actorless {
            String::new()
        } else {
            auth_identity
                .app_metadata
                .get(&key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let mut app_meta: Map<String, Value> = auth_identity.app_metadata.clone();
        if !actor_id.is_empty() {
            app_meta.insert(key, Value::String(actor_id.clone()));
        } else {
            app_meta.remove(&key);
        }
        let user_meta = auth_provider
            .and_then(|p| {
                auth_identity
                    .provider_identities
                    .iter()
                    .find(|pi| pi.provider.eq_ignore_ascii_case(p))
            })
            .map(|pi| pi.user_metadata.clone())
            .unwrap_or_default();

        let mfa_enabled = match mfa_enabled_override {
            Some(v) => v,
            None => MfaService::list_factors(store, &auth_identity.id)
                .await?
                .into_iter()
                .any(|f| f.status == crate::models::MfaFactorStatus::Enabled),
        };
        let token_version = if let TenantScope::Shop(ref shop_id) = *scope
            && !actor_id.is_empty()
        {
            AuthRepository::get_live_token_version(store, shop_id, &actor_id, actor_type).await?
        } else {
            1
        };

        let now_secs = now_ms.div_euclid(1_000);
        let ttl_secs = i64::try_from(policy.jwt_expires_in_secs.clamp(60, 86_400 * 30))
            .map_err(|_| EngineError::MathOverflow)?;
        let claims = AuthJwtClaims {
            actor_id,
            actor_type: actor_type.to_string(),
            auth_identity_id: auth_identity.id.clone(),
            auth_provider: auth_provider.map(ToOwned::to_owned),
            shop_id: match scope {
                TenantScope::Global => None,
                TenantScope::Shop(id) => Some(id.clone()),
            },
            token_version,
            mfa_enabled,
            mfa_challenge_completed_at: mfa_completed_at_ms.map(format_iso8601_utc_ms),
            app_metadata: app_meta,
            user_metadata: user_meta,
            purpose: None,
            jti: None,
            entity_id: None,
            iat: now_secs,
            exp: now_secs.saturating_add(ttl_secs),
        };
        sign_hs256_jwt(&claims, jwt_secret)
    }

    pub fn require_valid_auth_identity_id(raw: &str) -> Result<AuthIdentityId, EngineError> {
        let clean = require_non_empty(raw, "INVALID_AUTH_IDENTITY_ID", "Auth identity ID", 64)?;
        AuthIdentityId::parse(&clean)
    }
}

/// Checks Indian Standard Time (`UTC + 05:30`) inclusive/wrap-around shift bounds (`0..=23`).
pub fn is_within_ist_shift(start_hour: u8, end_hour: u8, now_ms: i64) -> bool {
    let ist_secs = now_ms.div_euclid(1_000).saturating_add(19_800);
    let hour = u8::try_from(ist_secs.rem_euclid(86_400) / 3_600).unwrap_or(0);
    if start_hour <= end_hour {
        hour >= start_hour && hour <= end_hour
    } else {
        hour >= start_hour || hour <= end_hour
    }
}

async fn ensure_active_staff_shift(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    user_id: &UserId,
    now_ms: i64,
) -> Result<(), EngineError> {
    if let Some((is_active, _ver, s_start, s_end, _)) =
        AuthIdentityService::load_actor_membership_state(store, shop_id, user_id).await?
    {
        if !is_active {
            return Err(EngineError::Unauthorized(
                "Staff membership has been revoked".to_string(),
            ));
        }
        if let (Some(start), Some(end)) = (s_start, s_end)
            && !is_within_ist_shift(start, end, now_ms)
        {
            return Err(EngineError::Forbidden {
                resource: "staff_shift".to_string(),
                operation: "outside_allowed_ist_shift".to_string(),
            });
        }
    }
    Ok(())
}
