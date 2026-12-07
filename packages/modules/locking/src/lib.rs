//! StoreOS V2 Distributed Locking, Rate Limiting, Idempotency & Edge Caching
//! (`packages/modules/locking`: Upstash Redis REST `/pipeline` + Cloudflare Workers Edge KV/Cache).

#[cfg(all(target_arch = "wasm32", feature = "cf-worker"))]
pub mod cf_edge;
pub mod config;
pub mod coordinator;
pub mod lua_scripts;
pub mod tag_cache;
pub mod tenant_cache;
pub mod transport;
pub mod upstash;

#[cfg(test)]
mod tests;

pub use config::{
    normalize_key_prefix, CircuitBreakerSettings, EdgeClock, FixedEdgeClock, UpstashRedisConfig,
    CLOUDFLARE_KV_MIN_TTL_SECS, DEFAULT_CACHE_TTL_SECS, DEFAULT_COMMAND_TIMEOUT_MS,
    DEFAULT_COMPRESSION_THRESHOLD_BYTES, DEFAULT_LOCK_TTL_SECS, DEFAULT_TENANT_HOST_CACHE_TTL_SECS,
    MAX_COMMAND_TIMEOUT_MS, MAX_DECOMPRESSED_CACHE_BYTES, MAX_LOCK_TTL_SECS,
    MAX_PIPELINE_COMMANDS, MIN_COMMAND_TIMEOUT_MS,
};
pub use coordinator::{AcquiredLease, HybridEdgeCacheRouter, LockCoordinator};
pub use tag_cache::{RedisTagCache, TagCacheOptions};
pub use tenant_cache::{
    cache_tenant_metadata, evict_tenant_host_caches, get_cached_json, put_cached_json,
    storefront_live_cache_key, tenant_host_cache_key,
};
pub use transport::{
    EdgeHttpBinaryRequest, EdgeHttpBinaryResponse, EdgeHttpRequest, EdgeHttpResponse,
    EdgeHttpTransport, NoopHttpTransport, RecordingHttpTransport,
};
pub use upstash::UpstashRedisClient;

#[cfg(all(target_arch = "wasm32", feature = "cf-worker"))]
pub use cf_edge::{
    CloudflareEdgeCacheApi, CloudflareKvEdgeCache, CloudflareRateLimitBinding, WorkerDateClock,
    WorkerFetchTransport,
};
