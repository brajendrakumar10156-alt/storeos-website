//! Zero-I/O Worker-local pre-D1 throttles: bounded leaky-bucket limiter, RAII in-flight concurrency
//! guard, two-phase weighted AI/LLM cost limiter, negative auth lookup cache, and `last_used` write coalescer.

use crate::types::EngineError;
use std::cell::RefCell;
use std::collections::HashMap;

const MAX_LOCAL_MAP_ENTRIES: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitDecision {
    pub allowed: bool,
    pub limit: u32,
    pub remaining: u32,
    pub reset_after_secs: u64,
    pub degraded: bool,
}

#[derive(Clone, Copy, Debug)]
struct BucketState {
    water_level_millis: u64,
    last_updated_ms: u64,
}

/// Bounded zero-I/O leaky-bucket limiter protecting D1/Argon2/Upstash from single-isolate floods.
#[derive(Debug)]
pub struct InMemoryLeakyBucket {
    capacity: u32,
    leak_per_sec: u32,
    max_entries: usize,
    buckets: RefCell<HashMap<String, BucketState>>,
}

impl InMemoryLeakyBucket {
    pub fn new(capacity: u32, leak_per_sec: u32) -> Self {
        Self {
            capacity: capacity.max(1),
            leak_per_sec: leak_per_sec.max(1),
            max_entries: MAX_LOCAL_MAP_ENTRIES,
            buckets: RefCell::new(HashMap::new()),
        }
    }

    pub fn try_consume(&self, key: &str, cost: u32, now_ms: u64) -> RateLimitDecision {
        let cost = cost.max(1);
        let mut map = self.buckets.borrow_mut();
        if map.len() >= self.max_entries
            && !map.contains_key(key)
            && let Some(evict_key) = map
                .iter()
                .min_by_key(|(_, st)| st.last_updated_ms)
                .map(|(k, _)| k.clone())
        {
            map.remove(&evict_key);
        }
        let state = map.entry(key.to_string()).or_insert(BucketState {
            water_level_millis: 0,
            last_updated_ms: now_ms,
        });
        let elapsed_ms = now_ms.saturating_sub(state.last_updated_ms);
        let leaked = elapsed_ms.saturating_mul(u64::from(self.leak_per_sec));
        state.water_level_millis = state.water_level_millis.saturating_sub(leaked);
        state.last_updated_ms = now_ms;

        let cap_millis = u64::from(self.capacity).saturating_mul(1_000);
        let add_millis = u64::from(cost).saturating_mul(1_000);
        let next_level = state.water_level_millis.saturating_add(add_millis);
        if next_level <= cap_millis {
            state.water_level_millis = next_level;
            let rem = u32::try_from((cap_millis - next_level) / 1_000).unwrap_or(0);
            RateLimitDecision {
                allowed: true,
                limit: self.capacity,
                remaining: rem,
                reset_after_secs: 1,
                degraded: false,
            }
        } else {
            let overflow_millis = next_level - cap_millis;
            let leak = u64::from(self.leak_per_sec).saturating_mul(1_000).max(1);
            let wait_secs = overflow_millis.div_ceil(leak).max(1);
            RateLimitDecision {
                allowed: false,
                limit: self.capacity,
                remaining: 0,
                reset_after_secs: wait_secs,
                degraded: false,
            }
        }
    }
}

/// Tracks active in-flight requests per tenant/route with automatic `Drop` decrement (`limit-conn`).
#[derive(Debug)]
pub struct InFlightTracker {
    max_concurrent: u32,
    active: RefCell<HashMap<String, u32>>,
}

impl InFlightTracker {
    pub fn new(max_concurrent: u32) -> Self {
        Self {
            max_concurrent: max_concurrent.max(1),
            active: RefCell::new(HashMap::new()),
        }
    }

    pub fn try_acquire(&self, scope_key: &str) -> Result<InFlightSlotGuard<'_>, EngineError> {
        let mut map = self.active.borrow_mut();
        if map.len() >= MAX_LOCAL_MAP_ENTRIES && !map.contains_key(scope_key) {
            map.retain(|_, cnt| *cnt > 0);
        }
        let count = map.entry(scope_key.to_string()).or_insert(0);
        if *count >= self.max_concurrent {
            return Err(EngineError::RateLimited {
                retry_after_secs: 1,
            });
        }
        *count = count.saturating_add(1);
        Ok(InFlightSlotGuard {
            tracker: self,
            key: scope_key.to_string(),
        })
    }
}

pub struct InFlightSlotGuard<'a> {
    tracker: &'a InFlightTracker,
    key: String,
}

impl Drop for InFlightSlotGuard<'_> {
    fn drop(&mut self) {
        let mut map = self.tracker.active.borrow_mut();
        if let Some(cnt) = map.get_mut(&self.key) {
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                map.remove(&self.key);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct WeightedWindow {
    used_units: i64,
    window_start_secs: u64,
}

/// Two-phase weighted limiter for AI/LLM tokens or heavy batch queries:
/// `precheck` fails closed if already exhausted, and `commit` debits actual tokens (with debt carryover).
#[derive(Debug)]
pub struct WeightedBudgetLimiter {
    max_units_per_window: i64,
    window_secs: u64,
    windows: RefCell<HashMap<String, WeightedWindow>>,
}

impl WeightedBudgetLimiter {
    pub fn new(max_units_per_window: i64, window_secs: u64) -> Self {
        Self {
            max_units_per_window: max_units_per_window.max(1),
            window_secs: window_secs.max(1),
            windows: RefCell::new(HashMap::new()),
        }
    }

    pub fn precheck_available(&self, key: &str, now_secs: u64) -> Result<i64, EngineError> {
        let mut map = self.windows.borrow_mut();
        let entry = map.entry(key.to_string()).or_insert(WeightedWindow {
            used_units: 0,
            window_start_secs: now_secs,
        });
        if now_secs.saturating_sub(entry.window_start_secs) >= self.window_secs {
            entry.used_units = 0;
            entry.window_start_secs = now_secs;
        }
        let rem = self.max_units_per_window.saturating_sub(entry.used_units);
        if rem <= 0 {
            let wait = self
                .window_secs
                .saturating_sub(now_secs.saturating_sub(entry.window_start_secs))
                .max(1);
            return Err(EngineError::RateLimited {
                retry_after_secs: wait,
            });
        }
        Ok(rem)
    }

    pub fn commit_usage(&self, key: &str, units: i64, now_secs: u64) -> i64 {
        let mut map = self.windows.borrow_mut();
        if map.len() >= MAX_LOCAL_MAP_ENTRIES
            && !map.contains_key(key)
            && let Some(old_k) = map
                .iter()
                .min_by_key(|(_, w)| w.window_start_secs)
                .map(|(k, _)| k.clone())
        {
            map.remove(&old_k);
        }
        let entry = map.entry(key.to_string()).or_insert(WeightedWindow {
            used_units: 0,
            window_start_secs: now_secs,
        });
        if now_secs.saturating_sub(entry.window_start_secs) >= self.window_secs {
            entry.used_units = 0;
            entry.window_start_secs = now_secs;
        }
        entry.used_units = entry.used_units.saturating_add(units.max(0));
        self.max_units_per_window.saturating_sub(entry.used_units)
    }
}

/// Bounded short-TTL negative cache blocking repeated invalid `sk_` or missing-account D1 floods.
#[derive(Debug)]
pub struct NegativeAuthCache {
    ttl_secs: u64,
    entries: RefCell<HashMap<String, u64>>,
}

impl NegativeAuthCache {
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            ttl_secs: ttl_secs.clamp(5, 300),
            entries: RefCell::new(HashMap::new()),
        }
    }

    pub fn is_cached_miss(&self, token_digest: &str, now_secs: u64) -> bool {
        let mut map = self.entries.borrow_mut();
        if let Some(&exp) = map.get(token_digest) {
            if now_secs <= exp {
                return true;
            }
            map.remove(token_digest);
        }
        false
    }

    pub fn record_miss(&self, token_digest: &str, now_secs: u64) {
        let mut map = self.entries.borrow_mut();
        if map.len() >= MAX_LOCAL_MAP_ENTRIES {
            map.retain(|_, exp| *exp > now_secs);
            if map.len() >= MAX_LOCAL_MAP_ENTRIES
                && let Some(oldest) = map.iter().min_by_key(|(_, e)| **e).map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(token_digest.to_string(), now_secs.saturating_add(self.ttl_secs));
    }
}

/// Debounces frequent `last_used_at_ms` D1 updates across hot API keys.
#[derive(Debug)]
pub struct WriteCoalescer {
    min_interval_ms: i64,
    last_flushed: RefCell<HashMap<String, i64>>,
}

impl WriteCoalescer {
    pub fn new(min_interval_ms: i64) -> Self {
        Self {
            min_interval_ms: min_interval_ms.max(1_000),
            last_flushed: RefCell::new(HashMap::new()),
        }
    }

    pub fn should_flush(&self, key: &str, now_ms: i64) -> bool {
        let mut map = self.last_flushed.borrow_mut();
        if map.len() >= MAX_LOCAL_MAP_ENTRIES
            && !map.contains_key(key)
            && let Some(old_k) = map.iter().min_by_key(|(_, ts)| **ts).map(|(k, _)| k.clone())
        {
            map.remove(&old_k);
        }
        if let Some(&prev) = map.get(key)
            && now_ms.saturating_sub(prev) < self.min_interval_ms
        {
            return false;
        }
        map.insert(key.to_string(), now_ms);
        true
    }
}

/// Collision-free tenant/domain/key/client rate-limit composite bucket keys.
pub struct RateLimitScopeKey;

impl RateLimitScopeKey {
    pub fn per_host_ip(host: &str, client_ip: &str) -> String {
        format!("host:{}:ip:{}", sanitize_key_part(host), sanitize_key_part(client_ip))
    }

    pub fn per_shop_key(shop_id: &str, key_id: &str, route_group: &str) -> String {
        format!(
            "shop:{}:key:{}:grp:{}",
            sanitize_key_part(shop_id),
            sanitize_key_part(key_id),
            sanitize_key_part(route_group)
        )
    }

    pub fn per_domain_ip(shop_id: &str, domain_id: &str, client_ip: &str) -> String {
        format!(
            "shop:{}:dom:{}:ip:{}",
            sanitize_key_part(shop_id),
            sanitize_key_part(domain_id),
            sanitize_key_part(client_ip)
        )
    }
}

fn sanitize_key_part(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}
