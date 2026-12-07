//! Thread-safe Rate Limiter (`InMemoryLeakyBucket` + `InFlightTracker` + IETF `RateLimit-*` headers),
//! per-host `CircuitBreaker`, and Hyperswitch-style Egress SSRF private/metadata IP blocker.

use ipnet::IpNet;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use storeos_kernel::gateway::throttle::{
    InFlightSlotGuard, InFlightTracker, InMemoryLeakyBucket, RateLimitDecision,
};
use storeos_kernel::types::EngineError;
use url::Url;

const BREAKER_FAILURE_THRESHOLD: u32 = 5;
const BREAKER_MAX_BACKOFF_SECS: u64 = 300;

#[derive(Debug)]
pub struct QuotaBucketRateLimiter {
    buckets: Mutex<InMemoryLeakyBucket>,
    in_flight: Mutex<InFlightTracker>,
}

impl QuotaBucketRateLimiter {
    pub fn new(capacity: u32, leak_per_sec: u32) -> Self {
        Self {
            buckets: Mutex::new(InMemoryLeakyBucket::new(capacity, leak_per_sec)),
            in_flight: Mutex::new(InFlightTracker::new(capacity.max(16))),
        }
    }

    pub fn try_acquire_bucket(&self, key: &str, cost: u32, now_ms: u64) -> RateLimitDecision {
        match self.buckets.lock() {
            Ok(guard) => guard.try_consume(key, cost, now_ms),
            Err(poisoned) => poisoned.into_inner().try_consume(key, cost, now_ms),
        }
    }

    pub fn in_flight_capacity_ok(&self, key: &str) -> Result<bool, EngineError> {
        let guard = match self.in_flight.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let slot: Result<InFlightSlotGuard<'_>, EngineError> = guard.try_acquire(key);
        slot.map(|_| true)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BreakerHostState {
    consecutive_failures: u32,
    trip_count: u32,
    open_until_secs: u64,
}

#[derive(Debug, Default)]
pub struct CircuitBreaker {
    hosts: Mutex<HashMap<String, BreakerHostState>>,
}

impl CircuitBreaker {
    pub fn check(&self, host: &str, now_secs: u64) -> Result<(), EngineError> {
        let key = host.trim().to_ascii_lowercase();
        let guard = match self.hosts.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(st) = guard.get(&key)
            && st.open_until_secs > now_secs
        {
            return Err(EngineError::CircuitOpen {
                dependency: key,
                retry_after_secs: st.open_until_secs.saturating_sub(now_secs).max(1),
            });
        }
        Ok(())
    }

    pub fn record_failure(&self, host: &str, now_secs: u64) {
        let key = host.trim().to_ascii_lowercase();
        let mut guard = match self.hosts.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let entry = guard.entry(key).or_default();
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        if entry.consecutive_failures >= BREAKER_FAILURE_THRESHOLD {
            entry.trip_count = entry.trip_count.saturating_add(1);
            let exp = entry.consecutive_failures.min(9);
            let backoff = 1_u64
                .checked_shl(exp)
                .unwrap_or(BREAKER_MAX_BACKOFF_SECS)
                .min(BREAKER_MAX_BACKOFF_SECS);
            entry.open_until_secs = now_secs.saturating_add(backoff);
        }
    }

    pub fn record_success(&self, host: &str) {
        let key = host.trim().to_ascii_lowercase();
        let mut guard = match self.hosts.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(entry) = guard.get_mut(&key) {
            entry.consecutive_failures = 0;
            entry.trip_count = 0;
            entry.open_until_secs = 0;
        }
    }
}

const BLOCKED_EGRESS_CIDRS: &[&str] = &[
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.0.0.0/24",
    "192.0.2.0/24",
    "192.168.0.0/16",
    "198.18.0.0/15",
    "224.0.0.0/4",
    "240.0.0.0/4",
    "::1/128",
    "::/128",
    "fc00::/7",
    "fe80::/10",
    "ff00::/8",
];

fn is_blocked_egress_ip(ip: IpAddr) -> bool {
    let check_ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    for raw_cidr in BLOCKED_EGRESS_CIDRS {
        if let Ok(net) = raw_cidr.parse::<IpNet>()
            && net.contains(&check_ip)
        {
            return true;
        }
    }
    false
}

/// Fail-closed outbound SSRF guard blocking non-HTTPS, embedded credentials, `.internal`/`.local`,
/// loopback, RFC1918 private networks, CGNAT, and cloud metadata IPs (`169.254.169.254`).
pub fn validate_outbound_egress_url(raw_url: &str, allow_http_dev: bool) -> Result<Url, EngineError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.len() > 2_048 {
        return Err(EngineError::Validation {
            code: "INVALID_EGRESS_URL",
            message: "Outbound URL must be 1..=2048 chars".to_string(),
        });
    }
    let parsed = Url::parse(trimmed).map_err(|_| EngineError::Validation {
        code: "INVALID_EGRESS_URL",
        message: "Malformed outbound URL".to_string(),
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::Forbidden {
            resource: "egress_url".to_string(),
            operation: "embedded_credentials_blocked".to_string(),
        });
    }
    match parsed.scheme() {
        "https" => {}
        "http" if allow_http_dev => {}
        _ => {
            return Err(EngineError::Forbidden {
                resource: "egress_url".to_string(),
                operation: "insecure_or_disallowed_scheme".to_string(),
            });
        }
    }
    let host_str = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_EGRESS_HOST",
            message: "Outbound URL requires a valid host".to_string(),
        })?;
    let clean_host = host_str.trim_matches(|c| c == '[' || c == ']').trim_end_matches('.');
    if clean_host == "localhost"
        || clean_host.ends_with(".localhost")
        || clean_host.ends_with(".local")
        || clean_host.ends_with(".internal")
        || clean_host == "metadata.google.internal"
    {
        return Err(EngineError::Forbidden {
            resource: "egress_url".to_string(),
            operation: "internal_hostname_ssrf_blocked".to_string(),
        });
    }
    if let Ok(ip) = clean_host.parse::<IpAddr>()
        && is_blocked_egress_ip(ip)
    {
        return Err(EngineError::Forbidden {
            resource: "egress_url".to_string(),
            operation: "private_or_metadata_ip_ssrf_blocked".to_string(),
        });
    }
    if let Ok(v4) = clean_host.parse::<Ipv4Addr>()
        && is_blocked_egress_ip(IpAddr::V4(v4))
    {
        return Err(EngineError::Forbidden {
            resource: "egress_url".to_string(),
            operation: "private_ipv4_ssrf_blocked".to_string(),
        });
    }
    if let Ok(v6) = clean_host.parse::<Ipv6Addr>()
        && is_blocked_egress_ip(IpAddr::V6(v6))
    {
        return Err(EngineError::Forbidden {
            resource: "egress_url".to_string(),
            operation: "private_ipv6_ssrf_blocked".to_string(),
        });
    }
    Ok(parsed)
}
