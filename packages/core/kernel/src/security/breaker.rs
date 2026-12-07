//! Scoped circuit breaker (`Closed -> Open -> Single-Probe HalfOpen`).

use crate::types::EngineError;
use std::cell::RefCell;
use std::collections::HashMap;

pub const MAX_BREAKER_ENTRIES: usize = 4_096;

#[derive(Clone, Debug)]
struct BreakerEntry {
    consecutive_failures: u32,
    consecutive_successes: u32,
    trip_count: u32,
    last_failure_at_secs: Option<u64>,
    opened_at_secs: Option<u64>,
    half_open_in_flight: bool,
}

#[derive(Debug)]
pub struct InMemorySemianBreaker {
    error_threshold: u32,
    cooldown_secs: u64,
    max_cooldown_secs: u64,
    failure_window_secs: u64,
    healthy_threshold: u32,
    max_entries: usize,
    states: RefCell<HashMap<String, BreakerEntry>>,
}

impl InMemorySemianBreaker {
    pub fn new(error_threshold: u32, cooldown_secs: u64) -> Self {
        let default_window = cooldown_secs.max(1).saturating_mul(2);
        Self::new_with_window(error_threshold, cooldown_secs, default_window)
    }

    pub fn new_with_window(
        error_threshold: u32,
        cooldown_secs: u64,
        failure_window_secs: u64,
    ) -> Self {
        let base_cd = cooldown_secs.max(1);
        Self {
            error_threshold: error_threshold.max(1),
            cooldown_secs: base_cd,
            max_cooldown_secs: base_cd.saturating_mul(8),
            failure_window_secs: failure_window_secs.max(1),
            healthy_threshold: 1,
            max_entries: MAX_BREAKER_ENTRIES,
            states: RefCell::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn with_backoff_cap(mut self, max_cooldown_secs: u64) -> Self {
        self.max_cooldown_secs = max_cooldown_secs.max(self.cooldown_secs);
        self
    }

    #[must_use]
    pub fn with_healthy_threshold(mut self, threshold: u32) -> Self {
        self.healthy_threshold = threshold.max(1);
        self
    }

    #[must_use]
    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    fn effective_cooldown(&self, trip_count: u32) -> u64 {
        let shift = trip_count.saturating_sub(1).min(10);
        let mult = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        self.cooldown_secs
            .saturating_mul(mult)
            .min(self.max_cooldown_secs)
    }

    /// Permits execution unless breaker is Open or another single half-open probe is active.
    pub fn allow(&self, scope_key: &str, now_secs: u64) -> Result<(), EngineError> {
        let mut states = self.states.borrow_mut();
        let Some(entry) = states.get_mut(scope_key) else {
            return Ok(());
        };

        if let Some(opened_at) = entry.opened_at_secs {
            let cooldown = self.effective_cooldown(entry.trip_count);
            let elapsed = now_secs.saturating_sub(opened_at);
            if elapsed < cooldown {
                return Err(EngineError::CircuitOpen {
                    dependency: scope_key.to_string(),
                    retry_after_secs: cooldown - elapsed,
                });
            }
            if entry.half_open_in_flight {
                return Err(EngineError::CircuitOpen {
                    dependency: scope_key.to_string(),
                    retry_after_secs: 1,
                });
            }
            entry.half_open_in_flight = true;
        }
        Ok(())
    }

    pub fn record_success(&self, scope_key: &str) {
        let mut states = self.states.borrow_mut();
        if self.healthy_threshold <= 1 {
            states.remove(scope_key);
            return;
        }
        let should_remove = if let Some(entry) = states.get_mut(scope_key) {
            entry.half_open_in_flight = false;
            entry.opened_at_secs = None;
            entry.consecutive_failures = 0;
            entry.consecutive_successes = entry.consecutive_successes.saturating_add(1);
            entry.consecutive_successes >= self.healthy_threshold
        } else {
            false
        };
        if should_remove {
            states.remove(scope_key);
        }
    }

    pub fn record_failure(&self, scope_key: &str, now_secs: u64) {
        let mut states = self.states.borrow_mut();
        if !states.contains_key(scope_key) && states.len() >= self.max_entries {
            let window = self.failure_window_secs;
            states.retain(|_, v| {
                v.opened_at_secs.is_some()
                    || v.last_failure_at_secs
                        .is_some_and(|ts| now_secs.saturating_sub(ts) <= window)
            });
            if states.len() >= self.max_entries
                && let Some(oldest_key) = states
                    .iter()
                    .min_by_key(|(_, v)| v.last_failure_at_secs.unwrap_or(0))
                    .map(|(k, _)| k.clone())
            {
                states.remove(&oldest_key);
            }
        }
        let entry = states.entry(scope_key.to_string()).or_insert(BreakerEntry {
            consecutive_failures: 0,
            consecutive_successes: 0,
            trip_count: 0,
            last_failure_at_secs: None,
            opened_at_secs: None,
            half_open_in_flight: false,
        });

        if entry.half_open_in_flight {
            entry.half_open_in_flight = false;
            entry.opened_at_secs = Some(now_secs);
            entry.last_failure_at_secs = Some(now_secs);
            entry.consecutive_successes = 0;
            entry.trip_count = entry.trip_count.saturating_add(1);
            return;
        }

        if let Some(last_ts) = entry.last_failure_at_secs
            && now_secs.saturating_sub(last_ts) > self.failure_window_secs
        {
            entry.consecutive_failures = 0;
        }
        entry.consecutive_successes = 0;
        entry.last_failure_at_secs = Some(now_secs);
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        if entry.consecutive_failures >= self.error_threshold {
            if entry.opened_at_secs.is_none() {
                entry.trip_count = entry.trip_count.saturating_add(1);
            }
            entry.opened_at_secs = Some(now_secs);
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn semian_breaker_trips_blocks_concurrent_probes_and_recovers() {
        let brk = InMemorySemianBreaker::new(2, 10);
        assert!(brk.allow("shiprocket:s1", 1).is_ok());

        brk.record_failure("shiprocket:s1", 1);
        brk.record_failure("shiprocket:s1", 2);
        assert!(matches!(
            brk.allow("shiprocket:s1", 5),
            Err(EngineError::CircuitOpen { retry_after_secs: 7, .. })
        ));

        // Cooldown elapsed: allow ONE half-open probe, reject second concurrent probe.
        assert!(brk.allow("shiprocket:s1", 12).is_ok());
        assert!(matches!(
            brk.allow("shiprocket:s1", 12),
            Err(EngineError::CircuitOpen { retry_after_secs: 1, .. })
        ));

        brk.record_success("shiprocket:s1");
        assert!(brk.allow("shiprocket:s1", 13).is_ok());
    }

    #[test]
    fn backoff_escalates_on_failed_probe_and_capacity_is_bounded() {
        let brk = InMemorySemianBreaker::new(1, 5)
            .with_backoff_cap(20)
            .with_healthy_threshold(2)
            .with_max_entries(2);
        brk.record_failure("dep_a", 10);
        assert!(matches!(
            brk.allow("dep_a", 11),
            Err(EngineError::CircuitOpen { retry_after_secs: 4, .. })
        ));
        // Half-open probe at t=15 fails -> trip_count becomes 2 -> 10s cooldown.
        assert!(brk.allow("dep_a", 15).is_ok());
        brk.record_failure("dep_a", 16);
        assert!(matches!(
            brk.allow("dep_a", 20),
            Err(EngineError::CircuitOpen { retry_after_secs: 6, .. })
        ));
        // Capacity bounded at 2 scopes.
        brk.record_failure("dep_b", 30);
        brk.record_failure("dep_c", 31);
        assert!(brk.states.borrow().len() <= 2);
    }
}
