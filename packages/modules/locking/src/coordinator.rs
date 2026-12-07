//! Deadlock-free sorted multi-key lock coordinator (`execute_with_keys`)
//! and strict `HybridEdgeCacheRouter` enforcing zero eventual-KV leaks for locks.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::rc::Rc;
use storeos_kernel::locking::{ensure_valid_ttl, EdgeCache, LinearizableLock};
use storeos_kernel::types::{
    BoxLocal, EdgeCacheKey, EngineError, LinearizableKey, LockOwnerToken, ScopedKey,
};

#[derive(Clone, Debug)]
pub struct AcquiredLease {
    pub key: ScopedKey,
    pub owner: LockOwnerToken,
}

/// Coordinates deadlock-free sorted multi-key locks with owner-verified LIFO release.
pub struct LockCoordinator {
    lock_store: Rc<dyn LinearizableLock>,
}

impl LockCoordinator {
    pub fn new(lock_store: Rc<dyn LinearizableLock>) -> Self {
        Self { lock_store }
    }

    /// Acquires `keys` in deterministic sorted order (eliminating AB-BA deadlocks), executes `work`,
    /// and guarantees owner-verified LIFO release on both success and failure.
    pub async fn execute_with_keys<F, Fut, T>(
        &self,
        keys: &[LinearizableKey],
        ttl_secs: u64,
        work: F,
    ) -> Result<T, EngineError>
    where
        F: FnOnce(&[AcquiredLease]) -> Fut,
        Fut: Future<Output = Result<T, EngineError>>,
    {
        if keys.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_LOCK_KEYS",
                message: "At least one LinearizableKey is required".to_string(),
            });
        }
        let valid_ttl = ensure_valid_ttl(ttl_secs)?;

        // Convert, validate linearizability, deduplicate, and sort lexicographically by scoped key.
        let mut sorted_map: BTreeMap<String, ScopedKey> = BTreeMap::new();
        for lk in keys {
            if !lk.requires_linearizable_store() {
                return Err(EngineError::Validation {
                    code: "NON_LINEARIZABLE_KEY",
                    message: "Key requires linearizable lock store".to_string(),
                });
            }
            let scoped = lk.to_scoped_key()?;
            sorted_map.insert(scoped.as_str().to_string(), scoped);
        }

        let mut acquired: Vec<AcquiredLease> = Vec::with_capacity(sorted_map.len());
        for (_, scoped_key) in sorted_map {
            match self.lock_store.acquire_lock(&scoped_key, valid_ttl).await {
                Ok(Some(owner)) => {
                    acquired.push(AcquiredLease {
                        key: scoped_key,
                        owner,
                    });
                }
                Ok(None) => {
                    self.release_lifo_best_effort(&acquired).await;
                    return Err(EngineError::Conflict {
                        message: format!(
                            "Resource lock busy for '{}'; please retry",
                            scoped_key.as_str()
                        ),
                    });
                }
                Err(err) => {
                    self.release_lifo_best_effort(&acquired).await;
                    return Err(err);
                }
            }
        }

        let outcome = work(&acquired).await;
        let release_res = self.release_lifo_strict(&acquired).await;

        match (outcome, release_res) {
            (Ok(value), Ok(())) => Ok(value),
            (Ok(_), Err(rel_err)) => Err(rel_err),
            (Err(work_err), _) => Err(work_err),
        }
    }

    pub async fn renew_leases(
        &self,
        leases: &[AcquiredLease],
        ttl_secs: u64,
    ) -> Result<(), EngineError> {
        let valid_ttl = ensure_valid_ttl(ttl_secs)?;
        for lease in leases {
            let renewed = self
                .lock_store
                .renew_lock(&lease.key, &lease.owner, valid_ttl)
                .await?;
            if !renewed {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Lost distributed lock lease while executing for '{}'",
                        lease.key.as_str()
                    ),
                });
            }
        }
        Ok(())
    }

    async fn release_lifo_best_effort(&self, leases: &[AcquiredLease]) {
        for lease in leases.iter().rev() {
            let _ = self
                .lock_store
                .release_lock(&lease.key, &lease.owner)
                .await;
        }
    }

    async fn release_lifo_strict(&self, leases: &[AcquiredLease]) -> Result<(), EngineError> {
        let mut first_err: Option<EngineError> = None;
        for lease in leases.iter().rev() {
            if let Err(err) = self
                .lock_store
                .release_lock(&lease.key, &lease.owner)
                .await
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// Partitioned L1 + L2 non-security cache router (`Cloudflare Cache/KV -> Upstash Redis`).
/// Strictly operates on `EdgeCacheKey` ONLY — NEVER accepts `LinearizableKey` security locks.
pub struct HybridEdgeCacheRouter {
    l1_edge: Rc<dyn EdgeCache>,
    l2_shared: Option<Rc<dyn EdgeCache>>,
}

impl HybridEdgeCacheRouter {
    pub fn new(l1_edge: Rc<dyn EdgeCache>, l2_shared: Option<Rc<dyn EdgeCache>>) -> Self {
        Self { l1_edge, l2_shared }
    }

    /// Reads from L1 (`CF Cache / KV`) first; on miss or transient L1 failure checks L2 (`Upstash Redis`) and backfills L1.
    pub async fn get_or_backfill_text(
        &self,
        key: &EdgeCacheKey,
        l1_ttl_secs: u64,
    ) -> Result<Option<String>, EngineError> {
        let valid_ttl = ensure_valid_ttl(l1_ttl_secs)?;
        match self.l1_edge.get_cached_text(key).await {
            Ok(Some(hit)) => return Ok(Some(hit)),
            Ok(None) => {}
            Err(err) if self.l2_shared.is_some() => {
                let _ = err;
            }
            Err(err) => return Err(err),
        }
        let Some(ref l2) = self.l2_shared else {
            return Ok(None);
        };
        if let Some(l2_hit) = l2.get_cached_text(key).await? {
            let _ = self.l1_edge.put_cached_text(key, &l2_hit, valid_ttl).await;
            return Ok(Some(l2_hit));
        }
        Ok(None)
    }

    /// Writes `value` into L2 (if configured) and L1 cleanly, deduplicating empty work.
    pub async fn put_everywhere_text(
        &self,
        key: &EdgeCacheKey,
        value: &str,
        l1_ttl_secs: u64,
        l2_ttl_secs: u64,
    ) -> Result<(), EngineError> {
        let valid_l1 = ensure_valid_ttl(l1_ttl_secs)?;
        let valid_l2 = ensure_valid_ttl(l2_ttl_secs)?;
        if let Some(ref l2) = self.l2_shared {
            l2.put_cached_text(key, value, valid_l2).await?;
        }
        self.l1_edge.put_cached_text(key, value, valid_l1).await
    }

    pub async fn delete_everywhere(&self, keys: &[&EdgeCacheKey]) -> Result<(), EngineError> {
        let mut seen = HashSet::with_capacity(keys.len());
        let mut first_err: Option<EngineError> = None;
        for key in keys {
            if seen.insert(key.as_url_str()) {
                if let Err(err) = self.l1_edge.delete_cached_key(key).await
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
                if let Some(ref l2) = self.l2_shared
                    && let Err(err) = l2.delete_cached_key(key).await
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl EdgeCache for HybridEdgeCacheRouter {
    fn get_cached_text<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, Option<String>> {
        Box::pin(async move {
            match self.l1_edge.get_cached_text(key).await {
                Ok(Some(hit)) => return Ok(Some(hit)),
                Ok(None) => {}
                Err(err) if self.l2_shared.is_some() => {
                    let _ = err;
                }
                Err(err) => return Err(err),
            }
            if let Some(ref l2) = self.l2_shared {
                return l2.get_cached_text(key).await;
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
        Box::pin(async move { self.put_everywhere_text(key, value, ttl_secs, ttl_secs).await })
    }

    fn delete_cached_key<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, ()> {
        Box::pin(async move { self.delete_everywhere(&[key]).await })
    }
}
