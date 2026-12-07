//! Tenant host & storefront live-bundle edge cache helpers (`EdgeCacheKey`-partitioned,
//! blocking shared-host & CORS cache poisoning across custom domains).

use crate::config::{CLOUDFLARE_KV_MIN_TTL_SECS, DEFAULT_TENANT_HOST_CACHE_TTL_SECS};
use serde::{de::DeserializeOwned, Serialize};
use storeos_kernel::locking::EdgeCache;
use storeos_kernel::security::sanitize::normalize_and_verify_host;
use storeos_kernel::types::{EdgeCacheKey, EngineError, PublishableKeyId, ShopId};

pub fn tenant_host_cache_key(shop_id: &ShopId, raw_host: &str) -> Result<EdgeCacheKey, EngineError> {
    let clean_host = normalize_and_verify_host(raw_host)?;
    EdgeCacheKey::try_new(
        shop_id,
        None,
        &format!("https://{clean_host}"),
        "/internal/tenant/host",
        &format!("host={clean_host}"),
    )
}

pub fn storefront_live_cache_key(
    shop_id: &ShopId,
    publishable_key: Option<&PublishableKeyId>,
    canonical_origin: &str,
    slug: &str,
) -> Result<EdgeCacheKey, EngineError> {
    EdgeCacheKey::try_new(
        shop_id,
        publishable_key,
        canonical_origin,
        &format!("/storefront/live/{slug}"),
        "",
    )
}

pub async fn get_cached_json<T: DeserializeOwned>(
    cache: &dyn EdgeCache,
    key: &EdgeCacheKey,
) -> Result<Option<T>, EngineError> {
    let Some(raw) = cache.get_cached_text(key).await? else {
        return Ok(None);
    };
    match serde_json::from_str::<T>(&raw) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(_) => {
            let _ = cache.delete_cached_key(key).await;
            Ok(None)
        }
    }
}

pub async fn put_cached_json<T: Serialize>(
    cache: &dyn EdgeCache,
    key: &EdgeCacheKey,
    value: &T,
    ttl_secs: u64,
) -> Result<(), EngineError> {
    let effective_ttl = ttl_secs.max(CLOUDFLARE_KV_MIN_TTL_SECS);
    let serialized = serde_json::to_string(value)
        .map_err(|e| EngineError::Permanent(format!("Failed to serialize edge cache payload: {e}")))?;
    cache.put_cached_text(key, &serialized, effective_ttl).await
}

pub async fn cache_tenant_metadata<T: Serialize>(
    cache: &dyn EdgeCache,
    shop_id: &ShopId,
    raw_host: &str,
    tenant_payload: &T,
) -> Result<EdgeCacheKey, EngineError> {
    let key = tenant_host_cache_key(shop_id, raw_host)?;
    put_cached_json(
        cache,
        &key,
        tenant_payload,
        DEFAULT_TENANT_HOST_CACHE_TTL_SECS,
    )
    .await?;
    Ok(key)
}

/// Immediately evicts edge-cached host entries when a domain changes, a store halts, or D1 promotes.
pub async fn evict_tenant_host_caches(
    cache: &dyn EdgeCache,
    shop_id: &ShopId,
    hostnames: &[String],
) -> Result<(), EngineError> {
    for raw_host in hostnames {
        let key = tenant_host_cache_key(shop_id, raw_host)?;
        cache.delete_cached_key(&key).await?;
    }
    Ok(())
}
