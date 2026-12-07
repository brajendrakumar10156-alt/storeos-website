//! OAuth 2.0 & OIDC redirect/callback flow (`google`, `github`, `oidc`, `cloud`):
//! PKCE S256 + nonce, single-use state consumption, `allowed_email_domains`, and fail-closed admin login.

use crate::identity_service::{
    AuthIdentityService, CreateAuthIdentityInput, CreateProviderIdentityInput,
    UpdateProviderIdentityInput,
};
use crate::models::{AuthIdentityDto, AuthSubjectKind, OAuthProviderKind, TenantScope};
use crate::oauth_config_service::{assert_secure_oauth_url, validate_callback_url};
use crate::repository::{opt_text, AuthRepository};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{random_bytes, random_hex};
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{AuthIdentityId, EngineError, OAuthAccountId, RequestContext, SecretString};
use storeos_mod_common::{
    commit_with_outbox, require_non_empty, row_opt_str, row_str, row_typed_id,
    validate_clean_metadata, validate_email_basic, OutboxMutation,
};
use url::Url;

const GOOGLE_AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GITHUB_AUTHORIZE_URL: &str = "https://github.com/login/oauth/authorize";
const DEFAULT_STATE_TTL_SECS: u64 = 1_200;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BeginOAuthInput {
    pub provider: OAuthProviderKind,
    pub client_id: String,
    pub authorization_endpoint: Option<String>,
    pub default_callback_url: String,
    pub requested_callback_url: Option<String>,
    #[serde(default)]
    pub allowed_callback_urls: Vec<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    pub state_ttl_secs: Option<u64>,
    pub allow_http_localhost: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthRedirectResult {
    pub location: String,
    pub state_key: String,
    pub callback_url: String,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConsumedOAuthState {
    pub state_key: String,
    pub provider: OAuthProviderKind,
    pub callback_url: String,
    pub nonce: Option<String>,
    pub code_verifier: Option<SecretString>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedOAuthClaimsInput {
    pub provider: OAuthProviderKind,
    pub subject_kind: AuthSubjectKind,
    pub external_subject: String,
    pub email: String,
    pub email_verified: bool,
    pub require_verified_email: bool,
    #[serde(default)]
    pub allowed_email_domains: Vec<String>,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    #[serde(default)]
    pub provider_tokens: Map<String, Value>,
    pub store_tokens: bool,
}

pub struct OAuthService;

impl OAuthService {
    /// Initiates OAuth/OIDC redirect with callback allowlisting, PKCE S256, nonce, and single-use state.
    pub async fn begin_oauth_redirect(
        store: &dyn SqlStore,
        scope: &TenantScope,
        req: BeginOAuthInput,
        now_ms: i64,
    ) -> Result<OAuthRedirectResult, EngineError> {
        let client_id = require_non_empty(&req.client_id, "INVALID_OAUTH_CLIENT_ID", "Client ID", 180)?;
        let requested = req
            .requested_callback_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let callback_url = match (requested, req.allowed_callback_urls.is_empty()) {
            (None, true) => assert_secure_oauth_url(&req.default_callback_url, req.allow_http_localhost)?,
            (Some(cb), _) => {
                validate_callback_url(cb, &req.allowed_callback_urls, req.allow_http_localhost)?
            }
            (None, false) => validate_callback_url(
                &req.default_callback_url,
                &req.allowed_callback_urls,
                req.allow_http_localhost,
            )?,
        };

        let state_key = random_hex(32)?;
        let ttl_secs = req.state_ttl_secs.unwrap_or(DEFAULT_STATE_TTL_SECS).clamp(60, 3_600);
        let expires_at_ms = now_ms
            .checked_add(
                i64::try_from(ttl_secs)
                    .map_err(|_| EngineError::MathOverflow)?
                    .saturating_mul(1_000),
            )
            .ok_or(EngineError::MathOverflow)?;

        let (nonce, code_verifier, code_challenge) = match req.provider {
            OAuthProviderKind::Oidc | OAuthProviderKind::Cloud => {
                let verifier_bytes = random_bytes(32)?;
                let verifier = URL_SAFE_NO_PAD.encode(&verifier_bytes);
                let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                let nonce = random_hex(16)?;
                (Some(nonce), Some(verifier), Some(challenge))
            }
            OAuthProviderKind::Google | OAuthProviderKind::Github => (None, None, None),
        };

        let base_url = match req.provider {
            OAuthProviderKind::Google => GOOGLE_AUTHORIZE_URL.to_string(),
            OAuthProviderKind::Github => GITHUB_AUTHORIZE_URL.to_string(),
            OAuthProviderKind::Oidc | OAuthProviderKind::Cloud => {
                let raw = req
                    .authorization_endpoint
                    .as_deref()
                    .ok_or_else(|| EngineError::Validation {
                        code: "MISSING_AUTH_ENDPOINT",
                        message: "OIDC/Cloud provider requires authorization_endpoint".to_string(),
                    })?;
                assert_secure_oauth_url(raw, req.allow_http_localhost)?
            }
        };

        let mut url = Url::parse(&base_url).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let scope_str = if req.scopes.is_empty() {
            match req.provider {
                OAuthProviderKind::Github => String::new(),
                _ => "openid email profile".to_string(),
            }
        } else {
            req.scopes.join(" ")
        };

        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("redirect_uri", &callback_url);
            pairs.append_pair("client_id", &client_id);
            pairs.append_pair("response_type", "code");
            pairs.append_pair("state", &state_key);
            if !scope_str.is_empty() {
                pairs.append_pair("scope", &scope_str);
            }
            if let Some(ref n) = nonce {
                pairs.append_pair("nonce", n);
            }
            if let Some(ref ch) = code_challenge {
                pairs.append_pair("code_challenge", ch);
                pairs.append_pair("code_challenge_method", "S256");
            }
        }

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO oauth_states
                 (state_key, tenant_scope, provider, callback_url, nonce, code_verifier,
                  expires_at_ms, consumed_at_ms, created_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, NULL, ?)",
                vec![
                    state_key.clone().into(),
                    scope.as_db_str().into(),
                    req.provider.as_str().into(),
                    callback_url.clone().into(),
                    opt_text(nonce.as_deref()),
                    opt_text(code_verifier.as_deref()),
                    expires_at_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;

        Ok(OAuthRedirectResult {
            location: url.to_string(),
            state_key,
            callback_url,
            expires_at_ms,
        })
    }

    /// Atomically consumes single-use OAuth state so replay callbacks are rejected.
    pub async fn consume_oauth_state(
        store: &dyn SqlStore,
        scope: &TenantScope,
        provider: OAuthProviderKind,
        state_key: &str,
        now_ms: i64,
    ) -> Result<ConsumedOAuthState, EngineError> {
        let clean = require_non_empty(state_key, "INVALID_OAUTH_STATE", "OAuth state", 128)?;
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE oauth_states SET consumed_at_ms = ?
                 WHERE state_key = ? AND tenant_scope = ? AND provider = ?
                   AND consumed_at_ms IS NULL AND expires_at_ms > ?
                 RETURNING state_key, callback_url, nonce, code_verifier",
                vec![
                    now_ms.into(),
                    clean.into(),
                    scope.as_db_str().into(),
                    provider.as_str().into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        let row = res
            .first()
            .and_then(|r| r.rows.first())
            .ok_or_else(|| {
                EngineError::Unauthorized("No state provided, or OAuth session expired".to_string())
            })?;
        Ok(ConsumedOAuthState {
            state_key: row_str(row, "state_key")?,
            provider,
            callback_url: row_str(row, "callback_url")?,
            nonce: row_opt_str(row, "nonce"),
            code_verifier: row_opt_str(row, "code_verifier").map(SecretString::new),
        })
    }

    /// Upserts verified OAuth claims into `auth_identity` + `oauth_accounts` (admin fail-closed).
    pub async fn complete_oauth_callback(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: VerifiedOAuthClaimsInput,
        now_ms: i64,
    ) -> Result<AuthIdentityDto, EngineError> {
        if req.require_verified_email && !req.email_verified {
            return Err(EngineError::Unauthorized(
                "Identity provider account email must be verified".to_string(),
            ));
        }
        let external_sub = require_non_empty(
            &req.external_subject,
            "INVALID_OAUTH_SUBJECT",
            "OAuth subject",
            128,
        )?;
        let email = validate_email_basic(&req.email, "INVALID_OAUTH_EMAIL")?;
        if let Some(ref avatar) = req.avatar_url {
            let _ = validate_public_https_url(avatar)?;
        }
        if !req.allowed_email_domains.is_empty() {
            let domain = email.split_once('@').map(|(_, d)| d).unwrap_or("");
            let domain_ok = req
                .allowed_email_domains
                .iter()
                .any(|d| d.trim().eq_ignore_ascii_case(domain));
            if !domain_ok {
                return Err(EngineError::Unauthorized(
                    "The email domain is not allowed to authenticate with this provider".to_string(),
                ));
            }
        }

        let scope = match req.subject_kind {
            AuthSubjectKind::Customer => TenantScope::Shop(ctx.shop_id.clone()),
            _ => TenantScope::Global,
        };
        let provider_key = req.provider.as_str();
        let mut user_meta = Map::new();
        user_meta.insert("email".to_string(), Value::String(email.clone()));
        if let Some(ref n) = req.display_name {
            user_meta.insert("name".to_string(), Value::String(n.clone()));
        }
        if let Some(ref p) = req.avatar_url {
            user_meta.insert("picture".to_string(), Value::String(p.clone()));
        }
        if let Some(ref g) = req.given_name {
            user_meta.insert("given_name".to_string(), Value::String(g.clone()));
        }
        if let Some(ref f) = req.family_name {
            user_meta.insert("family_name".to_string(), Value::String(f.clone()));
        }
        let stored_prov_meta = if req.store_tokens {
            let _ = validate_clean_metadata(&req.provider_tokens, "UNSEALED_OAUTH_TOKEN_FORBIDDEN")?;
            for k in req.provider_tokens.keys() {
                let norm = k.trim().to_ascii_lowercase().replace('-', "_");
                if matches!(
                    norm.as_str(),
                    "access_token" | "refresh_token" | "id_token" | "oauth_token"
                ) {
                    return Err(EngineError::Validation {
                        code: "UNSEALED_OAUTH_TOKEN_FORBIDDEN",
                        message: format!(
                            "Raw OAuth credential '{k}' cannot be persisted in plaintext metadata"
                        ),
                    });
                }
            }
            req.provider_tokens
        } else {
            Map::new()
        };

        if let Some(existing_pi) =
            AuthRepository::find_provider_identity(store, &scope, provider_key, &external_sub, false)
                .await?
        {
            if req.subject_kind != AuthSubjectKind::Customer {
                ensure_active_staff_membership(store, &ctx.shop_id, &email, provider_key).await?;
            }
            AuthIdentityService::update_provider_identity_oauth(
                store,
                sink,
                ctx,
                &existing_pi.id,
                UpdateProviderIdentityInput {
                    user_metadata: Some(user_meta),
                    provider_metadata: Some(stored_prov_meta),
                    entity_id: None,
                },
                now_ms,
            )
            .await?;
            return AuthIdentityService::retrieve_auth_identity(store, &existing_pi.auth_identity_id)
                .await;
        }

        if let Some(linked_row) = store
            .query_one_opt(
                "SELECT auth_identity_id FROM oauth_accounts
                 WHERE shop_id = ? AND provider = ? AND provider_subject = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), provider_key.into(), external_sub.clone().into()],
            )
            .await?
        {
            if req.subject_kind != AuthSubjectKind::Customer {
                ensure_active_staff_membership(store, &ctx.shop_id, &email, provider_key).await?;
            }
            let auth_id: AuthIdentityId = row_typed_id(&linked_row, "auth_identity_id")?;
            return AuthIdentityService::retrieve_auth_identity(store, &auth_id).await;
        }

        if req.subject_kind != AuthSubjectKind::Customer {
            ensure_active_staff_membership(store, &ctx.shop_id, &email, provider_key).await?;
        }

        let identity = AuthIdentityService::create_auth_identity(
            store,
            sink,
            ctx,
            CreateAuthIdentityInput {
                app_metadata: Map::new(),
                provider_identities: vec![CreateProviderIdentityInput {
                    tenant_scope: Some(scope),
                    provider: provider_key.to_string(),
                    entity_id: external_sub.clone(),
                    user_metadata: user_meta,
                    provider_metadata: stored_prov_meta,
                    is_email_verified: req.email_verified,
                    is_phone_verified: false,
                }],
            },
            now_ms,
        )
        .await?;

        let oauth_id = OAuthAccountId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO oauth_accounts
                 (id, shop_id, auth_identity_id, provider, provider_subject, email,
                  display_name, avatar_url, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&oauth_id).into(),
                    (&ctx.shop_id).into(),
                    (&identity.id).into(),
                    provider_key.into(),
                    external_sub.into(),
                    email.into(),
                    opt_text(req.display_name.as_deref()),
                    opt_text(req.avatar_url.as_deref()),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "auth.oauth.linked",
                serde_json::json!({ "provider": provider_key, "auth_identity_id": identity.id }),
            ),
            now_ms,
        )
        .await?;

        Ok(identity)
    }
}

async fn ensure_active_staff_membership(
    store: &dyn SqlStore,
    shop_id: &storeos_kernel::types::ShopId,
    email: &str,
    provider_key: &str,
) -> Result<(), EngineError> {
    let member_exists = store
        .query_one_opt(
            "SELECT u.id FROM users u
             JOIN shop_memberships m ON u.id = m.user_id
             WHERE u.email = ? AND u.deleted_at_ms IS NULL AND m.shop_id = ? AND m.is_active = 1 AND m.deleted_at_ms IS NULL LIMIT 1",
            vec![email.into(), shop_id.into()],
        )
        .await?
        .is_some();
    if !member_exists {
        return Err(EngineError::Unauthorized(format!(
            "No shop admin or staff account registered for this {provider_key} email"
        )));
    }
    Ok(())
}
