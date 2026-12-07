//! Free-Tier `$0` SQLite/D1 `LinearizableLock` & `IdempotencyStore` fallback adapter.

use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::locking::{
    ensure_valid_ttl, IdempotencyOutcome, IdempotencyStore, LinearizableLock, RateLimiter,
};
use storeos_kernel::types::{BoxLocal, EngineError, LockOwnerToken, ScopedKey};

pub struct SqlLockAndIdempotencyStore<'a, F> {
    store: &'a dyn SqlStore,
    now_ms_fn: F,
}

impl<'a, F: Fn() -> i64> SqlLockAndIdempotencyStore<'a, F> {
    pub fn new(store: &'a dyn SqlStore, now_ms_fn: F) -> Self {
        Self { store, now_ms_fn }
    }
}

impl<'a, F: Fn() -> i64 + 'a> LinearizableLock for SqlLockAndIdempotencyStore<'a, F> {
    fn acquire_lock<'b>(
        &'b self,
        key: &'b ScopedKey,
        ttl_secs: u64,
    ) -> BoxLocal<'b, Option<LockOwnerToken>> {
        Box::pin(async move {
            ensure_valid_ttl(ttl_secs)?;
            let now_ms = (self.now_ms_fn)();
            let ttl_ms = i64::try_from(ttl_secs)
                .map_err(|_| EngineError::MathOverflow)?
                .checked_mul(1_000)
                .ok_or(EngineError::MathOverflow)?;
            let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
            let owner = LockOwnerToken::new();

            let res = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "INSERT INTO orchestrator_locks (lock_key, owner_token, expires_at_ms)
                     VALUES (?, ?, ?)
                     ON CONFLICT(lock_key) DO UPDATE SET
                       owner_token = excluded.owner_token,
                       expires_at_ms = excluded.expires_at_ms
                     WHERE orchestrator_locks.expires_at_ms <= ?",
                    vec![
                        key.as_str().into(),
                        owner.as_str().into(),
                        expires_at_ms.into(),
                        now_ms.into(),
                    ],
                )])
                .await?;

            let won = res.first().is_some_and(|r| r.rows_affected == 1);
            if won {
                Ok(Some(owner))
            } else {
                Ok(None)
            }
        })
    }

    fn renew_lock<'b>(
        &'b self,
        key: &'b ScopedKey,
        owner: &'b LockOwnerToken,
        ttl_secs: u64,
    ) -> BoxLocal<'b, bool> {
        Box::pin(async move {
            ensure_valid_ttl(ttl_secs)?;
            let now_ms = (self.now_ms_fn)();
            let ttl_ms = i64::try_from(ttl_secs)
                .map_err(|_| EngineError::MathOverflow)?
                .checked_mul(1_000)
                .ok_or(EngineError::MathOverflow)?;
            let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
            let res = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE orchestrator_locks
                     SET expires_at_ms = ?
                     WHERE lock_key = ? AND owner_token = ? AND expires_at_ms > ?",
                    vec![
                        expires_at_ms.into(),
                        key.as_str().into(),
                        owner.as_str().into(),
                        now_ms.into(),
                    ],
                )])
                .await?;
            Ok(res.first().is_some_and(|r| r.rows_affected == 1))
        })
    }

    fn release_lock<'b>(
        &'b self,
        key: &'b ScopedKey,
        owner: &'b LockOwnerToken,
    ) -> BoxLocal<'b, bool> {
        Box::pin(async move {
            let res = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "DELETE FROM orchestrator_locks WHERE lock_key = ? AND owner_token = ?",
                    vec![key.as_str().into(), owner.as_str().into()],
                )])
                .await?;
            Ok(res.first().is_some_and(|r| r.rows_affected == 1))
        })
    }

    fn set_nx_once<'b>(&'b self, key: &'b ScopedKey, ttl_secs: u64) -> BoxLocal<'b, bool> {
        Box::pin(async move { Ok(self.acquire_lock(key, ttl_secs).await?.is_some()) })
    }

    fn release_nx_once<'b>(&'b self, key: &'b ScopedKey) -> BoxLocal<'b, ()> {
        Box::pin(async move {
            let _ = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "DELETE FROM orchestrator_locks WHERE lock_key = ?",
                    vec![key.as_str().into()],
                )])
                .await?;
            Ok(())
        })
    }
}

impl<'a, F: Fn() -> i64 + 'a> IdempotencyStore for SqlLockAndIdempotencyStore<'a, F> {
    fn begin_idempotent<'b>(
        &'b self,
        key: &'b ScopedKey,
        lease_secs: u64,
    ) -> BoxLocal<'b, IdempotencyOutcome> {
        Box::pin(async move {
            ensure_valid_ttl(lease_secs)?;
            let now_ms = (self.now_ms_fn)();
            let ttl_ms = i64::try_from(lease_secs)
                .map_err(|_| EngineError::MathOverflow)?
                .checked_mul(1_000)
                .ok_or(EngineError::MathOverflow)?;
            let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;

            let inserted = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "INSERT INTO orchestrator_kv_idempotency
                     (scoped_key, state, response_json, expires_at_ms, updated_at_ms)
                     VALUES (?, 'IN_PROGRESS', NULL, ?, ?)
                     ON CONFLICT(scoped_key) DO UPDATE SET
                       state = 'IN_PROGRESS',
                       response_json = NULL,
                       expires_at_ms = excluded.expires_at_ms,
                       updated_at_ms = excluded.updated_at_ms
                     WHERE orchestrator_kv_idempotency.expires_at_ms <= ?",
                    vec![
                        key.as_str().into(),
                        expires_at_ms.into(),
                        now_ms.into(),
                        now_ms.into(),
                    ],
                )])
                .await?;

            if inserted.first().is_some_and(|r| r.rows_affected == 1) {
                return Ok(IdempotencyOutcome::FirstRunPending);
            }

            let existing = self
                .store
                .query_one_opt(
                    "SELECT state, response_json FROM orchestrator_kv_idempotency WHERE scoped_key = ?",
                    vec![key.as_str().into()],
                )
                .await?;
            let Some(row) = existing else {
                return Ok(IdempotencyOutcome::InProgress);
            };
            let state = row.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "DONE"
                && let Some(raw) = row.get("response_json").and_then(Value::as_str)
            {
                let parsed: Value = serde_json::from_str(raw).map_err(|e| {
                    EngineError::Permanent(format!("Corrupt idempotency cache payload: {e}"))
                })?;
                return Ok(IdempotencyOutcome::CachedComplete(parsed));
            }
            Ok(IdempotencyOutcome::InProgress)
        })
    }

    fn complete_idempotent<'b>(
        &'b self,
        key: &'b ScopedKey,
        response: Value,
        retention_secs: u64,
    ) -> BoxLocal<'b, ()> {
        Box::pin(async move {
            ensure_valid_ttl(retention_secs)?;
            let now_ms = (self.now_ms_fn)();
            let ttl_ms = i64::try_from(retention_secs)
                .map_err(|_| EngineError::MathOverflow)?
                .checked_mul(1_000)
                .ok_or(EngineError::MathOverflow)?;
            let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
            let encoded = serde_json::to_string(&response)
                .map_err(|e| EngineError::Permanent(format!("Failed serializing idem payload: {e}")))?;
            let _ = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE orchestrator_kv_idempotency
                     SET state = 'DONE', response_json = ?, expires_at_ms = ?, updated_at_ms = ?
                     WHERE scoped_key = ?",
                    vec![
                        encoded.into(),
                        expires_at_ms.into(),
                        now_ms.into(),
                        key.as_str().into(),
                    ],
                )])
                .await?;
            Ok(())
        })
    }
}

impl<'a, F: Fn() -> i64 + 'a> RateLimiter for SqlLockAndIdempotencyStore<'a, F> {
    fn check_and_consume_rate_limit<'b>(
        &'b self,
        key: &'b ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'b, bool> {
        Box::pin(async move {
            let win = i64::try_from(window_secs.max(1)).map_err(|_| EngineError::MathOverflow)?;
            let now_ms = (self.now_ms_fn)();
            let now_s = now_ms.div_euclid(1_000);
            let bucket = now_s.div_euclid(win);
            let rkey = format!("rl:{}:{bucket}", key.as_str());
            let exp_ms = (bucket.saturating_add(1)).saturating_mul(win).saturating_mul(1_000);
            let cur = self
                .store
                .query_one_opt(
                    "SELECT CAST(state AS INTEGER) AS cnt FROM orchestrator_kv_idempotency WHERE scoped_key = ?",
                    vec![rkey.clone().into()],
                )
                .await?
                .and_then(|r| r.get("cnt").and_then(Value::as_i64))
                .unwrap_or(0);
            if cur >= i64::from(max_requests) {
                return Ok(false);
            }
            let next = cur.saturating_add(1).to_string();
            let _ = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "INSERT INTO orchestrator_kv_idempotency (scoped_key, state, response_json, expires_at_ms, updated_at_ms)
                     VALUES (?, ?, NULL, ?, ?)
                     ON CONFLICT(scoped_key) DO UPDATE SET state = excluded.state, updated_at_ms = excluded.updated_at_ms",
                    vec![rkey.into(), next.into(), exp_ms.into(), now_ms.into()],
                )])
                .await?;
            Ok(true)
        })
    }
}

/// `'static` `Rc<LocalEnv>` wrapper implementing `LinearizableLock` & `IdempotencyStore`
/// cleanly for `LockCoordinator` inside `!Send` sagas.
pub struct OwnedLocalLockStore(pub std::rc::Rc<crate::state::LocalEnv>);

impl LinearizableLock for OwnedLocalLockStore {
    fn acquire_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        ttl_secs: u64,
    ) -> BoxLocal<'a, Option<LockOwnerToken>> {
        Box::pin(async move { self.0.locks().acquire_lock(key, ttl_secs).await })
    }

    fn renew_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
        ttl_secs: u64,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move { self.0.locks().renew_lock(key, owner, ttl_secs).await })
    }

    fn release_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move { self.0.locks().release_lock(key, owner).await })
    }

    fn set_nx_once<'a>(&'a self, key: &'a ScopedKey, ttl_secs: u64) -> BoxLocal<'a, bool> {
        Box::pin(async move { self.0.locks().set_nx_once(key, ttl_secs).await })
    }
}

impl IdempotencyStore for OwnedLocalLockStore {
    fn begin_idempotent<'a>(
        &'a self,
        key: &'a ScopedKey,
        lease_secs: u64,
    ) -> BoxLocal<'a, IdempotencyOutcome> {
        Box::pin(async move { self.0.locks().begin_idempotent(key, lease_secs).await })
    }

    fn complete_idempotent<'a>(
        &'a self,
        key: &'a ScopedKey,
        response: Value,
        retention_secs: u64,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.0
                .locks()
                .complete_idempotent(key, response, retention_secs)
                .await
        })
    }
}

impl RateLimiter for OwnedLocalLockStore {
    fn check_and_consume_rate_limit<'a>(
        &'a self,
        key: &'a ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            self.0
                .locks()
                .check_and_consume_rate_limit(key, max_requests, window_secs)
                .await
        })
    }
}
