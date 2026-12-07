//! Owner-checked distributed locks, graceful
//! idempotency leases, rate limiter, and tenant+origin partitioned edge cache.

use crate::types::{BoxLocal, EdgeCacheKey, EngineError, LockOwnerToken, ScopedKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

/// Graceful idempotency status returned on checkout/payment retries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum IdempotencyOutcome {
    FirstRunPending,
    CachedComplete(Value),
    InProgress,
}

/// Distributed lock interface strictly enforcing owner-token verification on renew/release.
pub trait LinearizableLock {
    /// Returns `Some(LockOwnerToken)` on lock acquisition or `None` if held by another owner.
    fn acquire_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        ttl_secs: u64,
    ) -> BoxLocal<'a, Option<LockOwnerToken>>;

    /// Extends TTL only if the lock is still held by `owner`.
    fn renew_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
        ttl_secs: u64,
    ) -> BoxLocal<'a, bool>;

    /// Releases lock only if `owner` still matches (prevents unlocking next worker after timeout).
    fn release_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
    ) -> BoxLocal<'a, bool>;

    /// Atomic `SETNX` for single-use 12-digit UTR or webhook dedup claims.
    fn set_nx_once<'a>(&'a self, key: &'a ScopedKey, ttl_secs: u64) -> BoxLocal<'a, bool>;

    /// Best-effort cleanup of a single-use `SETNX` claim if pre-commit transactional work fails.
    fn release_nx_once<'a>(&'a self, _key: &'a ScopedKey) -> BoxLocal<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// Idempotency store ensuring duplicate clicks and retries never double-charge buyers.
pub trait IdempotencyStore {
    fn begin_idempotent<'a>(
        &'a self,
        key: &'a ScopedKey,
        lease_secs: u64,
    ) -> BoxLocal<'a, IdempotencyOutcome>;
    fn complete_idempotent<'a>(
        &'a self,
        key: &'a ScopedKey,
        response: Value,
        retention_secs: u64,
    ) -> BoxLocal<'a, ()>;
}

/// Sliding/fixed window rate limiter backed by linearizable Redis/Memory store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitOutcome {
    pub allowed: bool,
    pub remaining: u32,
    pub reset_after_secs: u64,
    pub degraded: bool,
}

impl RateLimitOutcome {
    #[must_use]
    pub const fn new(allowed: bool, remaining: u32, reset_after_secs: u64, degraded: bool) -> Self {
        Self {
            allowed,
            remaining,
            reset_after_secs,
            degraded,
        }
    }
}

pub trait RateLimiter {
    fn check_and_consume_rate_limit<'a>(
        &'a self,
        key: &'a ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'a, bool>;

    fn check_rate_limit_outcome<'a>(
        &'a self,
        key: &'a ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'a, RateLimitOutcome> {
        Box::pin(async move {
            let allowed = self
                .check_and_consume_rate_limit(key, max_requests, window_secs)
                .await?;
            Ok(RateLimitOutcome::new(
                allowed,
                if allowed { max_requests.saturating_sub(1) } else { 0 },
                window_secs,
                false,
            ))
        })
    }
}

/// Edge cache requiring strictly partitioned `EdgeCacheKey` (shop + pk + origin + path).
pub trait EdgeCache {
    fn get_cached_text<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, Option<String>>;
    fn put_cached_text<'a>(
        &'a self,
        key: &'a EdgeCacheKey,
        value: &'a str,
        ttl_secs: u64,
    ) -> BoxLocal<'a, ()>;
    fn delete_cached_key<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, ()>;
}

#[derive(Clone, Debug)]
enum IdemRecord {
    Pending { expires_at_secs: u64 },
    Complete { value: Value, expires_at_secs: u64 },
}

#[derive(Clone, Debug)]
struct RateBucket {
    count: u32,
    window_reset_at_secs: u64,
}

#[derive(Clone, Debug)]
struct OwnedLock {
    owner: LockOwnerToken,
    expires_at_secs: u64,
}

/// Deterministic in-memory lock, idempotency, rate-limit, and edge cache store for tests.
#[derive(Debug)]
pub struct MemoryLockStore {
    now_secs: RefCell<u64>,
    locks: RefCell<HashMap<String, OwnedLock>>,
    idempotency: RefCell<HashMap<String, IdemRecord>>,
    rate_counts: RefCell<HashMap<String, RateBucket>>,
    cache: RefCell<HashMap<String, (String, u64)>>,
}

impl Default for MemoryLockStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryLockStore {
    pub fn new() -> Self {
        Self {
            now_secs: RefCell::new(1),
            locks: RefCell::new(HashMap::new()),
            idempotency: RefCell::new(HashMap::new()),
            rate_counts: RefCell::new(HashMap::new()),
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub fn advance_time_secs(&self, delta_secs: u64) {
        let mut clock = self.now_secs.borrow_mut();
        *clock = clock.saturating_add(delta_secs);
    }

    fn current_secs(&self) -> u64 {
        *self.now_secs.borrow()
    }
}

impl LinearizableLock for MemoryLockStore {
    fn acquire_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        ttl_secs: u64,
    ) -> BoxLocal<'a, Option<LockOwnerToken>> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?;
            let now = self.current_secs();
            let mut locks = self.locks.borrow_mut();
            if locks
                .get(key.as_str())
                .is_some_and(|held| held.expires_at_secs > now)
            {
                return Ok(None);
            }
            let owner = LockOwnerToken::new();
            locks.insert(
                key.as_str().to_string(),
                OwnedLock {
                    owner: owner.clone(),
                    expires_at_secs: now.saturating_add(valid_ttl),
                },
            );
            Ok(Some(owner))
        })
    }

    fn renew_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
        ttl_secs: u64,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?;
            let now = self.current_secs();
            let mut locks = self.locks.borrow_mut();
            let Some(held) = locks.get_mut(key.as_str()) else {
                return Ok(false);
            };
            if held.expires_at_secs <= now || &held.owner != owner {
                return Ok(false);
            }
            held.expires_at_secs = now.saturating_add(valid_ttl);
            Ok(true)
        })
    }

    fn release_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            let now = self.current_secs();
            let mut locks = self.locks.borrow_mut();
            let matches_active = locks
                .get(key.as_str())
                .is_some_and(|held| held.expires_at_secs > now && &held.owner == owner);
            if !matches_active {
                return Ok(false);
            }
            locks.remove(key.as_str());
            Ok(true)
        })
    }

    fn set_nx_once<'a>(&'a self, key: &'a ScopedKey, ttl_secs: u64) -> BoxLocal<'a, bool> {
        Box::pin(async move { Ok(self.acquire_lock(key, ttl_secs).await?.is_some()) })
    }

    fn release_nx_once<'a>(&'a self, key: &'a ScopedKey) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.locks.borrow_mut().remove(key.as_str());
            Ok(())
        })
    }
}

impl IdempotencyStore for MemoryLockStore {
    fn begin_idempotent<'a>(
        &'a self,
        key: &'a ScopedKey,
        lease_secs: u64,
    ) -> BoxLocal<'a, IdempotencyOutcome> {
        Box::pin(async move {
            let valid_lease = ensure_valid_ttl(lease_secs)?;
            let now = self.current_secs();
            let mut map = self.idempotency.borrow_mut();
            match map.get(key.as_str()) {
                Some(IdemRecord::Complete {
                    value,
                    expires_at_secs,
                }) if *expires_at_secs > now => {
                    Ok(IdempotencyOutcome::CachedComplete(value.clone()))
                }
                Some(IdemRecord::Pending { expires_at_secs }) if *expires_at_secs > now => {
                    Ok(IdempotencyOutcome::InProgress)
                }
                _ => {
                    map.insert(
                        key.as_str().to_string(),
                        IdemRecord::Pending {
                            expires_at_secs: now.saturating_add(valid_lease),
                        },
                    );
                    Ok(IdempotencyOutcome::FirstRunPending)
                }
            }
        })
    }

    fn complete_idempotent<'a>(
        &'a self,
        key: &'a ScopedKey,
        response: Value,
        retention_secs: u64,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let valid_ret = ensure_valid_ttl(retention_secs)?;
            let now = self.current_secs();
            self.idempotency.borrow_mut().insert(
                key.as_str().to_string(),
                IdemRecord::Complete {
                    value: response,
                    expires_at_secs: now.saturating_add(valid_ret),
                },
            );
            Ok(())
        })
    }
}

impl RateLimiter for MemoryLockStore {
    fn check_and_consume_rate_limit<'a>(
        &'a self,
        key: &'a ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            let valid_win = ensure_valid_ttl(window_secs)?;
            let now = self.current_secs();
            let mut map = self.rate_counts.borrow_mut();
            let entry = map
                .entry(key.as_str().to_string())
                .or_insert(RateBucket {
                    count: 0,
                    window_reset_at_secs: now.saturating_add(valid_win),
                });
            if now >= entry.window_reset_at_secs {
                entry.count = 0;
                entry.window_reset_at_secs = now.saturating_add(valid_win);
            }
            if entry.count >= max_requests {
                return Ok(false);
            }
            entry.count += 1;
            Ok(true)
        })
    }
}

impl EdgeCache for MemoryLockStore {
    fn get_cached_text<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, Option<String>> {
        Box::pin(async move {
            let now = self.current_secs();
            let mut map = self.cache.borrow_mut();
            if let Some((val, exp)) = map.get(key.as_url_str()) {
                if *exp > now {
                    return Ok(Some(val.clone()));
                }
                map.remove(key.as_url_str());
            }
            Ok(None)
        })
    }

    fn put_cached_text<'a>(
        &'a self,
        key: &'a EdgeCacheKey,
        value: &'a str,
        ttl_secs: u64,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?;
            let now = self.current_secs();
            self.cache.borrow_mut().insert(
                key.as_url_str().to_string(),
                (value.to_string(), now.saturating_add(valid_ttl)),
            );
            Ok(())
        })
    }

    fn delete_cached_key<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.cache.borrow_mut().remove(key.as_url_str());
            Ok(())
        })
    }
}

pub fn ensure_valid_ttl(ttl_secs: u64) -> Result<u64, EngineError> {
    if ttl_secs == 0 {
        return Err(EngineError::Validation {
            code: "INVALID_TTL",
            message: "Lock or cache TTL must be at least 1 second".to_string(),
        });
    }
    Ok(ttl_secs)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::types::{InventoryItemId, LinearizableKey, ShopId};
    use futures::executor::block_on;

    #[test]
    fn expired_owner_cannot_unlock_active_second_worker() {
        let store = MemoryLockStore::new();
        let key = LinearizableKey::InventoryReserve {
            shop_id: ShopId::new(),
            item_id: InventoryItemId::new(),
        }
        .to_scoped_key()
        .expect("scoped key");

        let owner1 = block_on(store.acquire_lock(&key, 5))
            .expect("lock1 ok")
            .expect("acquired by worker 1");

        // Worker 1 stalls past TTL; Worker 2 acquires lock legitimately.
        store.advance_time_secs(6);
        let owner2 = block_on(store.acquire_lock(&key, 10))
            .expect("lock2 ok")
            .expect("acquired by worker 2");

        // Stale Worker 1 MUST fail to release Worker 2's active lock.
        let stale_release = block_on(store.release_lock(&key, &owner1)).expect("release call ok");
        assert!(!stale_release);

        // Worker 2 can still renew and release with its own token.
        assert!(block_on(store.renew_lock(&key, &owner2, 10)).expect("renew ok"));
        assert!(block_on(store.release_lock(&key, &owner2)).expect("release2 ok"));
    }
}
