//! Constant-time secret key verification & browser publishable origin resolution.

use crate::models::{AuthenticatedSecretKey, ResolvedPublishableKey};
use crate::repository::ApiKeyRepository;
use crate::token::{redact_key, verify_secret_hash_ct};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::rbac::enforce_publishable_origin;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    Actor, ApiKeyId, EngineError, PublishableKeyId, SecretString, ShopId, StoreDomainId,
};

pub struct ApiKeyAuthService;

impl ApiKeyAuthService {
    /// Narrows by `type = 'secret'`, exact `lookup_sha256` (with legacy `redacted` fallback),
    /// active revocation window, and verifies salted SHA-256 in constant time (`verify_secret_hash_ct`).
    pub async fn authenticate_secret_key(
        store: &dyn SqlStore,
        scope_shop_id: Option<&ShopId>,
        raw_token: &SecretString,
        now_ms: i64,
    ) -> Result<Option<AuthenticatedSecretKey>, EngineError> {
        let trimmed = raw_token.expose_secret().trim();
        if trimmed.is_empty() || !trimmed.starts_with("sk_") {
            return Ok(None);
        }
        let redacted = redact_key(trimmed);
        let lookup_sha256 = sha256_hex(trimmed.as_bytes());
        let candidates = ApiKeyRepository::find_active_secret_candidates_by_lookup(
            store,
            scope_shop_id,
            &lookup_sha256,
            &redacted,
            now_ms,
        )
        .await?;

        for cand in candidates {
            if verify_secret_hash_ct(raw_token, &cand.salt, &cand.token_hash)? {
                return Ok(Some(AuthenticatedSecretKey {
                    id: cand.id,
                    shop_id: cand.shop_id,
                    title: cand.title,
                    created_by: cand.created_by,
                }));
            }
        }
        Ok(None)
    }

    pub async fn touch_last_used(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        key_id: &ApiKeyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE api_keys SET last_used_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), shop_id.into(), key_id.into()],
            )])
            .await
            .map(|_| ())
    }

    pub async fn resolve_publishable_key(
        store: &dyn SqlStore,
        raw_token: &str,
        raw_origin: Option<&str>,
        now_ms: i64,
    ) -> Result<ResolvedPublishableKey, EngineError> {
        let trimmed = raw_token.trim();
        if !trimmed.starts_with("pk_") {
            return Err(EngineError::Unauthorized("Invalid publishable API key".into()));
        }
        let found = ApiKeyRepository::find_active_publishable_by_token(store, trimmed, now_ms)
            .await?
            .ok_or_else(|| {
                EngineError::Unauthorized("Publishable API key not found or revoked".into())
            })?;
        if found.revoked_at_ms.is_some_and(|at| at <= now_ms) {
            return Err(EngineError::Unauthorized("Publishable API key is revoked".into()));
        }

        let probe_actor = Actor::PublishableStorefront {
            key_id: PublishableKeyId::parse(found.id.as_str())?,
            shop_id: found.shop_id.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: raw_origin.unwrap_or("").to_string(),
        };
        enforce_publishable_origin(&probe_actor, &found.allowed_origins, raw_origin)?;

        let sc_map = ApiKeyRepository::load_sales_channels_for_keys(
            store,
            &found.shop_id,
            std::slice::from_ref(&found.id),
        )
        .await?;
        let sales_channel_ids = sc_map.get(&found.id).cloned().unwrap_or_default();

        Ok(ResolvedPublishableKey {
            id: found.id,
            shop_id: found.shop_id,
            allowed_origins: found.allowed_origins,
            allowed_domain_ids: found.allowed_domain_ids,
            sales_channel_ids,
        })
    }

    pub fn assert_publishable_key_matches_edge_host(
        resolved: &ResolvedPublishableKey,
        edge_domain_id: Option<&StoreDomainId>,
        raw_origin: Option<&str>,
    ) -> Result<(), EngineError> {
        if !resolved.allowed_domain_ids.is_empty() {
            let allowed = edge_domain_id
                .is_some_and(|did| resolved.allowed_domain_ids.contains(did));
            if !allowed {
                return Err(EngineError::Forbidden {
                    resource: "api_key".to_string(),
                    operation: "edge_domain_not_allowed".to_string(),
                });
            }
        }
        if !resolved.allowed_origins.is_empty() {
            let probe_actor = Actor::PublishableStorefront {
                key_id: PublishableKeyId::parse(resolved.id.as_str())?,
                shop_id: resolved.shop_id.clone(),
                customer_id: None,
                sales_channel_id: None,
                origin: raw_origin.unwrap_or("").to_string(),
            };
            enforce_publishable_origin(&probe_actor, &resolved.allowed_origins, raw_origin)?;
        }
        Ok(())
    }
}
