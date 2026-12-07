//! Linearizable Upstash Redis REST `/pipeline` client with circuit breaking,
//! owner-checked Lua CAS locks, atomic fixed-window rate limits, and idempotency.

use crate::config::{EdgeClock, MAX_LOCK_TTL_SECS, MAX_PIPELINE_COMMANDS, UpstashRedisConfig};
use crate::lua_scripts::{
    eval_single_key_cmd, extract_pipeline_result, result_as_i64, result_as_ok_bool,
    result_as_opt_string, LUA_CONSUME_FIXED_WINDOW_RATE, LUA_CONSUME_SLIDING_RATE,
    LUA_EXTEND_OWNED_LOCK, LUA_RELEASE_OWNED_LOCK,
};
use crate::transport::{EdgeHttpRequest, EdgeHttpTransport};
use serde_json::{json, Value};
use std::cell::Cell;
use std::rc::Rc;
use storeos_kernel::locking::{
    ensure_valid_ttl, EdgeCache, IdempotencyOutcome, IdempotencyStore, LinearizableLock,
    RateLimitOutcome, RateLimiter,
};
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::types::{BoxLocal, EdgeCacheKey, EngineError, LockOwnerToken, ScopedKey};

const BREAKER_SCOPE: &str = "upstash_redis";
const IN_PROGRESS_SENTINEL: &str = "__STOREOS_IDEM_IN_PROGRESS__";
const MAX_IDEM_RETENTION_SECS: u64 = 31_536_000;

/// Upstash Redis Serverless REST client implementing all linearizable kernel locking contracts.
pub struct UpstashRedisClient {
    config: UpstashRedisConfig,
    transport: Rc<dyn EdgeHttpTransport>,
    clock: Rc<dyn EdgeClock>,
    breaker: InMemorySemianBreaker,
    seq: Cell<u64>,
}

impl UpstashRedisClient {
    pub fn new(
        config: UpstashRedisConfig,
        transport: Rc<dyn EdgeHttpTransport>,
        clock: Rc<dyn EdgeClock>,
    ) -> Result<Self, EngineError> {
        config.validate()?;
        let breaker = InMemorySemianBreaker::new_with_window(
            config.breaker.error_threshold,
            config.breaker.cooldown_secs,
            config.breaker.failure_window_secs,
        );
        Ok(Self {
            config,
            transport,
            clock,
            breaker,
            seq: Cell::new(0),
        })
    }

    fn next_member_seq(&self) -> u64 {
        let next = self.seq.get().wrapping_add(1);
        self.seq.set(next);
        next
    }

    pub fn config(&self) -> &UpstashRedisConfig {
        &self.config
    }

    pub fn prefixed_key(&self, raw_key: &str) -> String {
        format!("{}{}", self.config.key_prefix, raw_key)
    }

    pub async fn exec_pipeline(&self, cmds: &[Value]) -> Result<Vec<Value>, EngineError> {
        if cmds.is_empty() {
            return Ok(Vec::new());
        }
        if cmds.len() > MAX_PIPELINE_COMMANDS {
            return Err(EngineError::Validation {
                code: "PIPELINE_BATCH_TOO_LARGE",
                message: format!(
                    "Redis pipeline batch of {} exceeds max {MAX_PIPELINE_COMMANDS}",
                    cmds.len()
                ),
            });
        }

        let now = self.clock.now_secs();
        self.breaker.allow(BREAKER_SCOPE, now)?;

        let payload = serde_json::to_string(cmds)
            .map_err(|e| EngineError::Permanent(format!("Redis command serialize failed: {e}")))?;

        let req = EdgeHttpRequest::post_json(
            &self.config.pipeline_url,
            vec![
                (
                    "Authorization".to_string(),
                    format!("Bearer {}", self.config.token.expose_secret()),
                ),
                ("Content-Type".to_string(), "application/json".to_string()),
            ],
            payload,
            self.config.command_timeout_ms,
        );

        let resp = match self.transport.send(req).await {
            Ok(r) => r,
            Err(err) => {
                self.breaker.record_failure(BREAKER_SCOPE, self.clock.now_secs());
                return Err(err);
            }
        };

        if resp.status >= 400 {
            self.breaker.record_failure(BREAKER_SCOPE, self.clock.now_secs());
            return Err(EngineError::Transient(format!(
                "Upstash REST rejected pipeline with HTTP {}",
                resp.status
            )));
        }

        let slots: Vec<Value> = match serde_json::from_str(&resp.body) {
            Ok(arr) => arr,
            Err(err) => {
                self.breaker.record_failure(BREAKER_SCOPE, self.clock.now_secs());
                return Err(EngineError::Transient(format!(
                    "Malformed Upstash JSON array: {err}"
                )));
            }
        };

        if slots.len() != cmds.len() {
            self.breaker.record_failure(BREAKER_SCOPE, self.clock.now_secs());
            return Err(EngineError::Transient(format!(
                "Upstash pipeline length mismatch: sent {}, got {}",
                cmds.len(),
                slots.len()
            )));
        }

        let mut extracted = Vec::with_capacity(slots.len());
        for idx in 0..slots.len() {
            match extract_pipeline_result(&slots, idx) {
                Ok(val) => extracted.push(val.clone()),
                Err(err) => {
                    self.breaker.record_failure(BREAKER_SCOPE, self.clock.now_secs());
                    return Err(err);
                }
            }
        }

        self.breaker.record_success(BREAKER_SCOPE);
        Ok(extracted)
    }

    /// Reads multiple partitioned `EdgeCacheKey` values in a single Redis pipeline round-trip.
    pub async fn get_cached_many(&self, keys: &[&EdgeCacheKey]) -> Result<Vec<Option<String>>, EngineError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(keys.len());
        for chunk in keys.chunks(MAX_PIPELINE_COMMANDS) {
            let cmds: Vec<Value> = chunk
                .iter()
                .map(|k| json!(["GET", self.prefixed_key(k.as_url_str())]))
                .collect();
            let results = match self.exec_pipeline(&cmds).await {
                Ok(res) => res,
                Err(err) if self.config.cache_fail_open_on_transient && err.is_transient() => {
                    out.extend(std::iter::repeat_n(None, chunk.len()));
                    continue;
                }
                Err(err) => return Err(err),
            };
            for val in &results {
                out.push(result_as_opt_string(val)?);
            }
        }
        Ok(out)
    }
}

impl LinearizableLock for UpstashRedisClient {
    fn acquire_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        ttl_secs: u64,
    ) -> BoxLocal<'a, Option<LockOwnerToken>> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?.min(MAX_LOCK_TTL_SECS);
            let owner = LockOwnerToken::new();
            let redis_key = self.prefixed_key(key.as_str());
            let res = self
                .exec_pipeline(&[json!([
                    "SET",
                    redis_key,
                    owner.as_str(),
                    "NX",
                    "EX",
                    valid_ttl
                ])])
                .await?;
            let slot0 = res.first().ok_or_else(|| {
                EngineError::Transient("Missing Redis SET result slot".to_string())
            })?;
            if result_as_ok_bool(slot0)? {
                Ok(Some(owner))
            } else {
                Ok(None)
            }
        })
    }

    fn renew_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
        ttl_secs: u64,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?.min(MAX_LOCK_TTL_SECS);
            let redis_key = self.prefixed_key(key.as_str());
            let cmd = eval_single_key_cmd(
                LUA_EXTEND_OWNED_LOCK,
                &redis_key,
                &[json!(owner.as_str()), json!(valid_ttl)],
            );
            let res = self.exec_pipeline(&[cmd]).await?;
            let slot0 = res.first().ok_or_else(|| {
                EngineError::Transient("Missing Redis Lua renew result slot".to_string())
            })?;
            Ok(result_as_i64(slot0)? == 1)
        })
    }

    fn release_lock<'a>(
        &'a self,
        key: &'a ScopedKey,
        owner: &'a LockOwnerToken,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            let redis_key = self.prefixed_key(key.as_str());
            let cmd = eval_single_key_cmd(
                LUA_RELEASE_OWNED_LOCK,
                &redis_key,
                &[json!(owner.as_str())],
            );
            let res = self.exec_pipeline(&[cmd]).await?;
            let slot0 = res.first().ok_or_else(|| {
                EngineError::Transient("Missing Redis Lua release result slot".to_string())
            })?;
            Ok(result_as_i64(slot0)? == 1)
        })
    }

    fn release_nx_once<'a>(&'a self, key: &'a ScopedKey) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let redis_key = self.prefixed_key(key.as_str());
            let _ = self.exec_pipeline(&[json!(["DEL", redis_key])]).await?;
            Ok(())
        })
    }

    fn set_nx_once<'a>(&'a self, key: &'a ScopedKey, ttl_secs: u64) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?.min(MAX_IDEM_RETENTION_SECS);
            let redis_key = self.prefixed_key(key.as_str());
            let res = self
                .exec_pipeline(&[json!(["SET", redis_key, "1", "NX", "EX", valid_ttl])])
                .await?;
            let slot0 = res.first().ok_or_else(|| {
                EngineError::Transient("Missing Redis SETNX result slot".to_string())
            })?;
            result_as_ok_bool(slot0)
        })
    }
}

impl IdempotencyStore for UpstashRedisClient {
    fn begin_idempotent<'a>(
        &'a self,
        key: &'a ScopedKey,
        lease_secs: u64,
    ) -> BoxLocal<'a, IdempotencyOutcome> {
        Box::pin(async move {
            let valid_lease = ensure_valid_ttl(lease_secs)?.min(MAX_LOCK_TTL_SECS);
            let redis_key = self.prefixed_key(key.as_str());
            let res = self
                .exec_pipeline(&[
                    json!(["SET", redis_key, IN_PROGRESS_SENTINEL, "NX", "EX", valid_lease]),
                    json!(["GET", redis_key]),
                ])
                .await?;
            let set_slot = res.first().ok_or_else(|| {
                EngineError::Transient("Missing idempotency SET result slot".to_string())
            })?;
            if result_as_ok_bool(set_slot)? {
                return Ok(IdempotencyOutcome::FirstRunPending);
            }

            let get_slot = res.get(1).ok_or_else(|| {
                EngineError::Transient("Missing idempotency GET result slot".to_string())
            })?;
            match result_as_opt_string(get_slot)? {
                None => Ok(IdempotencyOutcome::InProgress),
                Some(ref raw) if raw == IN_PROGRESS_SENTINEL => Ok(IdempotencyOutcome::InProgress),
                Some(raw) => {
                    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
                        EngineError::Permanent(format!(
                            "Corrupt stored idempotency JSON payload: {e}"
                        ))
                    })?;
                    Ok(IdempotencyOutcome::CachedComplete(parsed))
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
            let valid_ret = ensure_valid_ttl(retention_secs)?.min(MAX_IDEM_RETENTION_SECS);
            let serialized = serde_json::to_string(&response).map_err(|e| {
                EngineError::Permanent(format!("Failed to serialize idempotency response: {e}"))
            })?;
            let redis_key = self.prefixed_key(key.as_str());
            let _ = self
                .exec_pipeline(&[json!(["SET", redis_key, serialized, "EX", valid_ret])])
                .await?;
            Ok(())
        })
    }
}

impl RateLimiter for UpstashRedisClient {
    fn check_and_consume_rate_limit<'a>(
        &'a self,
        key: &'a ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'a, bool> {
        Box::pin(async move {
            if max_requests == 0 {
                return Err(EngineError::Validation {
                    code: "INVALID_RATE_MAX",
                    message: "Rate limit max_requests must exceed 0".to_string(),
                });
            }
            let valid_win = ensure_valid_ttl(window_secs)?.min(MAX_LOCK_TTL_SECS);
            let redis_key = self.prefixed_key(key.as_str());
            let cmd = eval_single_key_cmd(
                LUA_CONSUME_FIXED_WINDOW_RATE,
                &redis_key,
                &[json!(valid_win), json!(i64::from(max_requests))],
            );
            let res = match self.exec_pipeline(&[cmd]).await {
                Ok(r) => r,
                Err(err) if self.config.rate_limit_fail_open_on_transient && err.is_transient() => {
                    return Ok(true);
                }
                Err(err) => return Err(err),
            };
            let slot0 = res.first().ok_or_else(|| {
                EngineError::Transient("Missing Redis Lua rate-limit slot".to_string())
            })?;
            Ok(result_as_i64(slot0)? == 1)
        })
    }

    fn check_rate_limit_outcome<'a>(
        &'a self,
        key: &'a ScopedKey,
        max_requests: u32,
        window_secs: u64,
    ) -> BoxLocal<'a, RateLimitOutcome> {
        Box::pin(async move {
            if max_requests == 0 {
                return Err(EngineError::Validation {
                    code: "INVALID_RATE_MAX",
                    message: "Rate limit max_requests must exceed 0".to_string(),
                });
            }
            let valid_win = ensure_valid_ttl(window_secs)?.min(MAX_LOCK_TTL_SECS);
            let now_ms = self.clock.now_secs().saturating_mul(1_000);
            let window_ms = valid_win.saturating_mul(1_000);
            let member = format!("{now_ms}:{}", self.next_member_seq());
            let redis_key = self.prefixed_key(key.as_str());
            let cmd = eval_single_key_cmd(
                LUA_CONSUME_SLIDING_RATE,
                &redis_key,
                &[
                    json!(now_ms),
                    json!(window_ms),
                    json!(i64::from(max_requests)),
                    json!(member),
                ],
            );
            let res = match self.exec_pipeline(&[cmd]).await {
                Ok(r) => r,
                Err(err) if self.config.rate_limit_fail_open_on_transient && err.is_transient() => {
                    return Ok(RateLimitOutcome::new(
                        true,
                        max_requests.saturating_sub(1),
                        valid_win,
                        true,
                    ));
                }
                Err(err) => return Err(err),
            };
            let slot0 = res.first().ok_or_else(|| {
                EngineError::Transient("Missing Redis Lua sliding rate-limit slot".to_string())
            })?;
            let arr = slot0.as_array().ok_or_else(|| {
                EngineError::Transient(format!("Expected 3-element Lua array, got: {slot0}"))
            })?;
            let allowed_i = arr.first().and_then(Value::as_i64).ok_or_else(|| {
                EngineError::Transient("Missing allowed flag in Lua sliding rate reply".to_string())
            })?;
            let rem_i = arr.get(1).and_then(Value::as_i64).unwrap_or(0);
            let retry_i = arr.get(2).and_then(Value::as_i64).unwrap_or(1);
            let remaining = u32::try_from(rem_i.max(0)).unwrap_or(u32::MAX);
            let reset_after = u64::try_from(retry_i.max(1)).unwrap_or(1);
            Ok(RateLimitOutcome::new(allowed_i == 1, remaining, reset_after, false))
        })
    }
}

impl EdgeCache for UpstashRedisClient {
    fn get_cached_text<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, Option<String>> {
        Box::pin(async move {
            let redis_key = self.prefixed_key(key.as_url_str());
            let res = match self.exec_pipeline(&[json!(["GET", redis_key])]).await {
                Ok(r) => r,
                Err(err) if self.config.cache_fail_open_on_transient && err.is_transient() => {
                    return Ok(None);
                }
                Err(err) => return Err(err),
            };
            let slot0 = res.first().ok_or_else(|| {
                EngineError::Transient("Missing Redis GET slot".to_string())
            })?;
            result_as_opt_string(slot0)
        })
    }

    fn put_cached_text<'a>(
        &'a self,
        key: &'a EdgeCacheKey,
        value: &'a str,
        ttl_secs: u64,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let valid_ttl = ensure_valid_ttl(ttl_secs)?.min(MAX_IDEM_RETENTION_SECS);
            let redis_key = self.prefixed_key(key.as_url_str());
            if let Err(err) = self
                .exec_pipeline(&[json!(["SET", redis_key, value, "EX", valid_ttl])])
                .await
            {
                if self.config.cache_fail_open_on_transient && err.is_transient() {
                    return Ok(());
                }
                return Err(err);
            }
            Ok(())
        })
    }

    fn delete_cached_key<'a>(&'a self, key: &'a EdgeCacheKey) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let redis_key = self.prefixed_key(key.as_url_str());
            if let Err(err) = self.exec_pipeline(&[json!(["DEL", redis_key])]).await {
                if self.config.cache_fail_open_on_transient && err.is_transient() {
                    return Ok(());
                }
                return Err(err);
            }
            Ok(())
        })
    }
}
