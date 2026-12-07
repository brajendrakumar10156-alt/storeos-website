//! Tenant-scoped lock/KV/edge-cache keys and owner-verified unique `LockOwnerToken`.
//!
//! Fixes StoreOS V1 `cf_redis.rs` prefix omission bugs (`whd`, `oauthst`, `oauthtk`) via
//! exhaustive enum matching and isolates edge caches by `(shop_id, publishable_key, origin)`.

use super::{
    DeliveryTaskId, EngineError, InventoryItemId, PlatformCycleId, PlatformPayoutBatchId,
    PublishableKeyId, RiderId, ShopId, SubscriptionCycleId, UlidId,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

const MAX_KEY_SEGMENT_LEN: usize = 128;

/// Validated, tenant-prefixed key permitted for KV, Redis, or lock providers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScopedKey(String);

impl ScopedKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ScopedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Unique owner token bound to one distributed lock acquisition (prevents expired unlock races).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LockOwnerToken(UlidId);

impl LockOwnerToken {
    pub fn new() -> Self {
        Self(UlidId::new())
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        Ok(Self(UlidId::parse(raw)?))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Default for LockOwnerToken {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for LockOwnerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// State-critical key namespaces that MUST use linearizable Redis/DO locks (never eventual KV).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinearizableKey {
    CheckoutIdem { shop_id: ShopId, key: String },
    InventoryReserve { shop_id: ShopId, item_id: InventoryItemId },
    WebhookDedup { shop_id: ShopId, provider: String, event_id: String },
    OAuthState { state_hash: String },
    OAuthToken { shop_id: ShopId, session_id: String },
    MfaChallengeVerify { shop_id: ShopId, challenge_id: String },
    RateLimit { shop_id: ShopId, scope: String, subject: String },
    DeliveryTaskDispatch { shop_id: ShopId, task_id: DeliveryTaskId },
    RiderActiveClaim { shop_id: ShopId, rider_id: RiderId },
    TrackingWebhookDedup { shop_id: ShopId, provider: String, dedup_key: String },
    PhoneRelaySession { shop_id: ShopId, session_id: String },
    GpsPingRateLimit { shop_id: ShopId, rider_id: RiderId },
    SubscriptionSweepLease { shop_id: ShopId },
    SubscriptionCycleCharge { shop_id: ShopId, cycle_id: SubscriptionCycleId },
    SubscriptionWebhookDedup { shop_id: ShopId, provider: String, event_id: String },
    PlatformBillingSweepLease,
    PlatformCycleCharge { shop_id: ShopId, cycle_id: PlatformCycleId },
    PlatformWebhookDedup { provider: String, event_id: String },
    PlatformWalletDebit { shop_id: ShopId },
    PlatformPayoutDispatch { batch_id: PlatformPayoutBatchId },
}

impl LinearizableKey {
    /// Exhaustive compile-time check ensuring every state-critical namespace stays linearizable.
    pub const fn requires_linearizable_store(&self) -> bool {
        match self {
            Self::CheckoutIdem { .. }
            | Self::InventoryReserve { .. }
            | Self::WebhookDedup { .. }
            | Self::OAuthState { .. }
            | Self::OAuthToken { .. }
            | Self::MfaChallengeVerify { .. }
            | Self::RateLimit { .. }
            | Self::DeliveryTaskDispatch { .. }
            | Self::RiderActiveClaim { .. }
            | Self::TrackingWebhookDedup { .. }
            | Self::PhoneRelaySession { .. }
            | Self::GpsPingRateLimit { .. }
            | Self::SubscriptionSweepLease { .. }
            | Self::SubscriptionCycleCharge { .. }
            | Self::SubscriptionWebhookDedup { .. }
            | Self::PlatformBillingSweepLease
            | Self::PlatformCycleCharge { .. }
            | Self::PlatformWebhookDedup { .. }
            | Self::PlatformWalletDebit { .. }
            | Self::PlatformPayoutDispatch { .. } => true,
        }
    }

    pub fn to_scoped_key(&self) -> Result<ScopedKey, EngineError> {
        let formatted = match self {
            Self::CheckoutIdem { shop_id, key } => {
                let clean = validate_segment("checkout_key", key)?;
                format!("storeos:v2:chk:{shop_id}:{clean}")
            }
            Self::InventoryReserve { shop_id, item_id } => {
                format!("storeos:v2:inv:{shop_id}:{item_id}")
            }
            Self::WebhookDedup { shop_id, provider, event_id } => {
                let prov = validate_segment("provider", provider)?;
                let eid = validate_segment("event_id", event_id)?;
                format!("storeos:v2:whd:{shop_id}:{prov}:{eid}")
            }
            Self::OAuthState { state_hash } => {
                let hash = validate_segment("oauth_state_hash", state_hash)?;
                format!("storeos:v2:oauthst:{hash}")
            }
            Self::OAuthToken { shop_id, session_id } => {
                let sid = validate_segment("oauth_session_id", session_id)?;
                format!("storeos:v2:oauthtk:{shop_id}:{sid}")
            }
            Self::MfaChallengeVerify { shop_id, challenge_id } => {
                let cid = validate_segment("mfa_challenge_id", challenge_id)?;
                format!("storeos:v2:mfa:{shop_id}:{cid}")
            }
            Self::RateLimit { shop_id, scope, subject } => {
                let sc = validate_segment("rate_scope", scope)?;
                let sub = validate_segment("rate_subject", subject)?;
                format!("storeos:v2:rl:{shop_id}:{sc}:{sub}")
            }
            Self::DeliveryTaskDispatch { shop_id, task_id } => {
                format!("storeos:v2:dtk:{shop_id}:{task_id}")
            }
            Self::RiderActiveClaim { shop_id, rider_id } => {
                format!("storeos:v2:rdr:{shop_id}:{rider_id}")
            }
            Self::TrackingWebhookDedup { shop_id, provider, dedup_key } => {
                let prov = validate_segment("provider", provider)?;
                let dk = validate_segment("dedup_key", dedup_key)?;
                format!("storeos:v2:twd:{shop_id}:{prov}:{dk}")
            }
            Self::PhoneRelaySession { shop_id, session_id } => {
                let sid = validate_segment("phone_relay_session_id", session_id)?;
                format!("storeos:v2:phrel:{shop_id}:{sid}")
            }
            Self::GpsPingRateLimit { shop_id, rider_id } => {
                format!("storeos:v2:gpsrl:{shop_id}:{rider_id}")
            }
            Self::SubscriptionSweepLease { shop_id } => {
                format!("storeos:v2:subswp:{shop_id}")
            }
            Self::SubscriptionCycleCharge { shop_id, cycle_id } => {
                format!("storeos:v2:subchg:{shop_id}:{cycle_id}")
            }
            Self::SubscriptionWebhookDedup { shop_id, provider, event_id } => {
                let prov = validate_segment("provider", provider)?;
                let eid = validate_segment("event_id", event_id)?;
                format!("storeos:v2:subwhd:{shop_id}:{prov}:{eid}")
            }
            Self::PlatformBillingSweepLease => "storeos:v2:pbswp".to_string(),
            Self::PlatformCycleCharge { shop_id, cycle_id } => {
                format!("storeos:v2:pbchg:{shop_id}:{cycle_id}")
            }
            Self::PlatformWebhookDedup { provider, event_id } => {
                let prov = validate_segment("provider", provider)?;
                let eid = validate_segment("event_id", event_id)?;
                format!("storeos:v2:pbwhd:{prov}:{eid}")
            }
            Self::PlatformWalletDebit { shop_id } => {
                format!("storeos:v2:pbwal:{shop_id}")
            }
            Self::PlatformPayoutDispatch { batch_id } => {
                format!("storeos:v2:pbpay:{batch_id}")
            }
        };
        Ok(ScopedKey(formatted))
    }
}

/// Edge cache key partitioned strictly by tenant, publishable key, origin, path, and query hash.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EdgeCacheKey(String);

impl EdgeCacheKey {
    pub fn try_new(
        shop_id: &ShopId,
        publishable_key: Option<&PublishableKeyId>,
        canonical_origin: &str,
        route_path: &str,
        normalized_query: &str,
    ) -> Result<Self, EngineError> {
        let pk_part = publishable_key.map_or("anon", PublishableKeyId::as_str);
        let origin_clean = canonical_origin.trim();
        if origin_clean.is_empty() {
            return Err(EngineError::Validation {
                code: "MISSING_ORIGIN",
                message: "Edge cache key requires a canonical origin".to_string(),
            });
        }

        let clean_path = route_path.trim().trim_start_matches('/');
        if clean_path.contains("..") || clean_path.contains(['?', '#', '\\', '\n', '\r']) {
            return Err(EngineError::Validation {
                code: "INVALID_CACHE_PATH",
                message: "Route path contains disallowed characters".to_string(),
            });
        }

        let origin_hash = short_sha256_16(origin_clean.as_bytes());
        let query_hash = short_sha256_16(normalized_query.as_bytes());

        Ok(Self(format!(
            "https://edge.storeos.internal/v2/{shop_id}/{pk_part}/{origin_hash}/{clean_path}?q={query_hash}"
        )))
    }

    pub fn as_url_str(&self) -> &str {
        &self.0
    }
}

fn validate_segment(field: &'static str, raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_KEY_SEGMENT_LEN {
        return Err(EngineError::Validation {
            code: "INVALID_KEY_SEGMENT",
            message: format!("Key segment '{field}' must be 1..={MAX_KEY_SEGMENT_LEN} bytes"),
        });
    }
    if trimmed.contains("..")
        || trimmed.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, ':' | '/' | '\\')
        })
    {
        return Err(EngineError::Validation {
            code: "INVALID_KEY_SEGMENT",
            message: format!("Key segment '{field}' contains illegal delimiter or traversal"),
        });
    }
    Ok(trimmed.to_string())
}

fn short_sha256_16(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hex::encode(hasher.finalize());
    digest.get(..16).unwrap_or(&digest).to_string()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn linearizable_keys_enforce_segments_and_prefix_namespaces() {
        let shop = ShopId::new();
        let whd = LinearizableKey::WebhookDedup {
            shop_id: shop.clone(),
            provider: "razorpay".to_string(),
            event_id: "evt_01JXYZ".to_string(),
        };
        assert!(whd.requires_linearizable_store());
        let scoped = whd.to_scoped_key().expect("valid webhook dedup key");
        assert!(scoped.as_str().starts_with(&format!("storeos:v2:whd:{shop}:razorpay:")));

        let bad = LinearizableKey::CheckoutIdem {
            shop_id: shop,
            key: "bad:key/../etc".to_string(),
        };
        assert!(matches!(
            bad.to_scoped_key(),
            Err(EngineError::Validation { code: "INVALID_KEY_SEGMENT", .. })
        ));
    }

    #[test]
    fn edge_cache_key_isolates_publishable_keys_and_origins() {
        let shop = ShopId::new();
        let pk_web = PublishableKeyId::new();
        let pk_wa = PublishableKeyId::new();

        let k1 = EdgeCacheKey::try_new(
            &shop,
            Some(&pk_web),
            "https://brand.example.com",
            "/store/products",
            "limit=20",
        )
        .expect("cache key 1");
        let k2 = EdgeCacheKey::try_new(
            &shop,
            Some(&pk_wa),
            "https://brand.example.com",
            "/store/products",
            "limit=20",
        )
        .expect("cache key 2");
        let k3 = EdgeCacheKey::try_new(
            &shop,
            Some(&pk_web),
            "https://other.example.com",
            "/store/products",
            "limit=20",
        )
        .expect("cache key 3");

        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
    }
}
