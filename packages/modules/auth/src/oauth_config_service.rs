//! Per-shop BYO OAuth client configuration (`seal_secret_v2`), callback URL allowlisting,
//! HTTPS/localhost SSRF checks, and linked-provider administrative inspection.

use crate::identity_service::AuthIdentityService;
use crate::models::{OAuthProviderConfigDto, OAuthProviderKind};
use crate::repository::opt_text;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{AuthIdentityId, EngineError, RequestContext, SecretString, ShopId, UlidId};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_read, require_non_empty, row_bool, row_i64,
    row_opt_str, row_str, OutboxMutation,
};
use url::Url;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigureOAuthProviderInput {
    pub provider: OAuthProviderKind,
    pub is_enabled: bool,
    pub client_id: String,
    pub client_secret: Option<SecretString>,
    pub redirect_uri_override: Option<String>,
    #[serde(default)]
    pub allowed_callback_urls: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolvedOAuthClientSecret {
    pub provider: OAuthProviderKind,
    pub client_id: String,
    pub client_secret: Option<SecretString>,
    pub redirect_uri_override: Option<String>,
    pub allowed_callback_urls: Vec<String>,
}

pub fn assert_secure_oauth_url(raw: &str, allow_http_localhost: bool) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.bytes().any(|b| b.is_ascii_control())
    {
        return Err(EngineError::Validation {
            code: "INVALID_OAUTH_URL",
            message: "OAuth URL must be 1..=1024 non-control ASCII chars".to_string(),
        });
    }
    let parsed = Url::parse(trimmed).map_err(|_| EngineError::Validation {
        code: "INVALID_OAUTH_URL",
        message: "OAuth URL is malformed".to_string(),
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::Validation {
            code: "SSRF_BLOCKED_URL",
            message: "OAuth URL must not contain embedded userinfo credentials".to_string(),
        });
    }
    if parsed.port() == Some(0) {
        return Err(EngineError::Validation {
            code: "INVALID_OAUTH_URL",
            message: "OAuth URL port cannot be 0".to_string(),
        });
    }
    let host = parsed.host_str().unwrap_or("");
    let is_local = matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    if parsed.scheme() == "http" && allow_http_localhost && is_local {
        return Ok(parsed.to_string());
    }
    validate_public_https_url(trimmed)
}

pub fn validate_callback_url(
    candidate: &str,
    allowlist: &[String],
    allow_http_localhost: bool,
) -> Result<String, EngineError> {
    let validated = assert_secure_oauth_url(candidate, allow_http_localhost)?;
    if allowlist.is_empty() {
        return Err(EngineError::Forbidden {
            resource: "oauth_callback_url".to_string(),
            operation: "empty_callback_allowlist".to_string(),
        });
    }
    let matched = allowlist.iter().any(|allowed| allowed.trim() == validated);
    if !matched {
        return Err(EngineError::Forbidden {
            resource: "oauth_callback_url".to_string(),
            operation: "callback_not_in_allowlist".to_string(),
        });
    }
    Ok(validated)
}

pub struct OAuthConfigService;

impl OAuthConfigService {
    pub async fn configure_oauth_provider(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: ConfigureOAuthProviderInput,
        sealing_key: &SecretString,
        now_ms: i64,
    ) -> Result<OAuthProviderConfigDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "auth_provider", "write")?;
        let client_id =
            require_non_empty(&req.client_id, "INVALID_OAUTH_CLIENT_ID", "OAuth client_id", 180)?;
        let redirect_override = req
            .redirect_uri_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|u| assert_secure_oauth_url(u, false))
            .transpose()?;
        let mut clean_allowlist = Vec::with_capacity(req.allowed_callback_urls.len());
        for url_str in &req.allowed_callback_urls {
            clean_allowlist.push(assert_secure_oauth_url(url_str, false)?);
        }
        let allowlist_json = serde_json::to_string(&clean_allowlist)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let aad = format!("shop:{}:oauth:{}", ctx.shop_id, req.provider.as_str());
        let sealed_secret = match req
            .client_secret
            .as_ref()
            .filter(|s| !s.expose_secret().trim().is_empty())
        {
            Some(sec) => Some(seal_secret_v2(sealing_key, &aad, sec)?),
            None => None,
        };
        let id = UlidId::new();

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO oauth_provider_configs
                 (id, shop_id, provider, is_enabled, client_id, client_secret_sealed,
                  redirect_uri_override, allowed_callback_urls_json, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(shop_id, provider) DO UPDATE SET
                   is_enabled = excluded.is_enabled,
                   client_id = excluded.client_id,
                   client_secret_sealed = CASE
                     WHEN excluded.client_secret_sealed != '' THEN excluded.client_secret_sealed
                     ELSE oauth_provider_configs.client_secret_sealed
                   END,
                   redirect_uri_override = excluded.redirect_uri_override,
                   allowed_callback_urls_json = excluded.allowed_callback_urls_json,
                   updated_at_ms = excluded.updated_at_ms",
                vec![
                    id.as_str().into(),
                    (&ctx.shop_id).into(),
                    req.provider.as_str().into(),
                    req.is_enabled.into(),
                    client_id.clone().into(),
                    sealed_secret.clone().unwrap_or_default().into(),
                    opt_text(redirect_override.as_deref()),
                    allowlist_json.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "auth.oauth_provider.updated",
                serde_json::json!({ "provider": req.provider.as_str(), "is_enabled": req.is_enabled }),
            ),
            now_ms,
        )
        .await?;

        let has_client_secret = sealed_secret.is_some()
            || store
                .query_one_opt(
                    "SELECT (client_secret_sealed != '') AS has_sec FROM oauth_provider_configs WHERE shop_id = ? AND provider = ?",
                    vec![(&ctx.shop_id).into(), req.provider.as_str().into()],
                )
                .await?
                .and_then(|r| row_bool(&r, "has_sec").ok())
                .unwrap_or(false);

        Ok(OAuthProviderConfigDto {
            id,
            shop_id: ctx.shop_id.clone(),
            provider: req.provider,
            is_enabled: req.is_enabled,
            client_id,
            has_client_secret,
            redirect_uri_override: redirect_override,
            allowed_callback_urls: clean_allowlist,
            updated_at_ms: now_ms,
        })
    }

    pub async fn resolve_oauth_client_internal(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        provider: OAuthProviderKind,
        sealing_key: &SecretString,
    ) -> Result<Option<ResolvedOAuthClientSecret>, EngineError> {
        let Some(row) = store
            .query_one_opt(
                "SELECT client_id, client_secret_sealed, redirect_uri_override, allowed_callback_urls_json
                 FROM oauth_provider_configs WHERE shop_id = ? AND provider = ? AND is_enabled = 1",
                vec![shop_id.into(), provider.as_str().into()],
            )
            .await?
        else {
            return Ok(None);
        };
        let aad = format!("shop:{shop_id}:oauth:{}", provider.as_str());
        let sealed = row_str(&row, "client_secret_sealed")?;
        let client_secret = if sealed.trim().is_empty() {
            None
        } else {
            Some(unseal_secret_v2(sealing_key, &aad, &sealed)?)
        };
        let allow_raw = row_str(&row, "allowed_callback_urls_json")?;
        let allowed_callback_urls: Vec<String> = serde_json::from_str(&allow_raw).map_err(|e| {
            EngineError::Permanent(format!("Corrupt allowed_callback_urls_json: {e}"))
        })?;
        Ok(Some(ResolvedOAuthClientSecret {
            provider,
            client_id: row_str(&row, "client_id")?,
            client_secret,
            redirect_uri_override: row_opt_str(&row, "redirect_uri_override"),
            allowed_callback_urls,
        }))
    }

    pub async fn list_oauth_providers(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<OAuthProviderConfigDto>, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "auth_provider", "read")?;
        let res = store
            .query_all(
                "SELECT id, provider, is_enabled, client_id, (client_secret_sealed != '') AS has_sec,
                        redirect_uri_override, allowed_callback_urls_json, updated_at_ms
                 FROM oauth_provider_configs WHERE shop_id = ? ORDER BY provider ASC",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            let allow_raw = row_str(row, "allowed_callback_urls_json")?;
            let allowed_callback_urls: Vec<String> =
                serde_json::from_str(&allow_raw).map_err(|e| {
                    EngineError::Permanent(format!("Corrupt allowed_callback_urls_json: {e}"))
                })?;
            out.push(OAuthProviderConfigDto {
                id: UlidId::parse(&row_str(row, "id")?)?,
                shop_id: ctx.shop_id.clone(),
                provider: OAuthProviderKind::parse(&row_str(row, "provider")?)?,
                is_enabled: row_bool(row, "is_enabled")?,
                client_id: row_str(row, "client_id")?,
                has_client_secret: row_bool(row, "has_sec")?,
                redirect_uri_override: row_opt_str(row, "redirect_uri_override"),
                allowed_callback_urls,
                updated_at_ms: row_i64(row, "updated_at_ms")?,
            });
        }
        Ok(out)
    }

    pub async fn list_user_auth_providers(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        auth_identity_id: &AuthIdentityId,
    ) -> Result<Value, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        let identity = AuthIdentityService::retrieve_auth_identity(store, auth_identity_id).await?;
        let oauth_res = store
            .query_all(
                "SELECT id, provider, provider_subject, updated_at_ms FROM oauth_accounts
                 WHERE shop_id = ? AND auth_identity_id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), auth_identity_id.into()],
            )
            .await?;
        let oauth_accounts: Vec<Value> = oauth_res.rows.into_iter().map(Value::Object).collect();
        Ok(serde_json::json!({
            "auth_identity": identity,
            "oauth_accounts": oauth_accounts
        }))
    }
}
