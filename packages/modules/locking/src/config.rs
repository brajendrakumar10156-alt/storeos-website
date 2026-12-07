//! Strict configuration & security bounds for Upstash Redis, edge caches, and circuit breakers.

use storeos_kernel::security::sanitize::{normalize_and_verify_host, validate_public_https_url};
use storeos_kernel::types::{EngineError, SecretString};
use url::Url;

pub const DEFAULT_LOCK_TTL_SECS: u64 = 60;
pub const MAX_LOCK_TTL_SECS: u64 = 86_400;
pub const DEFAULT_COMMAND_TIMEOUT_MS: u32 = 3_000;
pub const MIN_COMMAND_TIMEOUT_MS: u32 = 250;
pub const MAX_COMMAND_TIMEOUT_MS: u32 = 30_000;
pub const DEFAULT_CACHE_TTL_SECS: u64 = 3_600;
pub const DEFAULT_COMPRESSION_THRESHOLD_BYTES: usize = 2_048;
pub const MAX_DECOMPRESSED_CACHE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PIPELINE_COMMANDS: usize = 64;
pub const CLOUDFLARE_KV_MIN_TTL_SECS: u64 = 60;
pub const DEFAULT_TENANT_HOST_CACHE_TTL_SECS: u64 = 120;
const MIN_TOKEN_LEN: usize = 16;

/// Abstract clock returning Unix epoch seconds (`wasm32`-safe, deterministic in offline tests).
pub trait EdgeClock {
    fn now_secs(&self) -> u64;
}

/// Deterministic test/fixed clock avoiding `std::time::SystemTime::now()` on WASM isolates.
#[derive(Clone, Debug)]
pub struct FixedEdgeClock {
    now_secs: std::cell::Cell<u64>,
}

impl FixedEdgeClock {
    pub fn new(initial_secs: u64) -> Self {
        Self {
            now_secs: std::cell::Cell::new(initial_secs),
        }
    }

    pub fn advance_secs(&self, delta: u64) {
        self.now_secs.set(self.now_secs.get().saturating_add(delta));
    }

    pub fn set_secs(&self, ts: u64) {
        self.now_secs.set(ts);
    }
}

impl EdgeClock for FixedEdgeClock {
    fn now_secs(&self) -> u64 {
        self.now_secs.get()
    }
}

/// Circuit breaker thresholds protecting isolates from hung Redis endpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CircuitBreakerSettings {
    pub error_threshold: u32,
    pub cooldown_secs: u64,
    pub failure_window_secs: u64,
}

impl Default for CircuitBreakerSettings {
    fn default() -> Self {
        Self {
            error_threshold: 4,
            cooldown_secs: 15,
            failure_window_secs: 30,
        }
    }
}

impl CircuitBreakerSettings {
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.error_threshold == 0 || self.cooldown_secs == 0 || self.failure_window_secs == 0 {
            return Err(EngineError::Validation {
                code: "INVALID_BREAKER_CONFIG",
                message: "Circuit breaker threshold, cooldown, and window must exceed 0"
                    .to_string(),
            });
        }
        if self.failure_window_secs < self.cooldown_secs {
            return Err(EngineError::Validation {
                code: "INVALID_BREAKER_WINDOW",
                message: "Circuit failure window must be >= cooldown seconds".to_string(),
            });
        }
        Ok(())
    }
}

/// Validated Upstash Redis REST configuration with SSRF checks and redacted bearer credentials.
#[derive(Clone, Debug)]
pub struct UpstashRedisConfig {
    pub pipeline_url: String,
    pub token: SecretString,
    pub command_timeout_ms: u32,
    pub default_cache_ttl_secs: u64,
    pub key_prefix: String,
    pub breaker: CircuitBreakerSettings,
    pub cache_fail_open_on_transient: bool,
    pub rate_limit_fail_open_on_transient: bool,
}

impl UpstashRedisConfig {
    pub fn new(
        base_url: &str,
        token: SecretString,
        key_prefix: impl Into<String>,
    ) -> Result<Self, EngineError> {
        let verified_base = validate_public_https_url(base_url)?;
        let parsed = Url::parse(&verified_base).map_err(|_| EngineError::Validation {
            code: "INVALID_UPSTASH_URL",
            message: "Malformed Upstash REST URL".to_string(),
        })?;
        let host = parsed.host_str().ok_or_else(|| EngineError::Validation {
            code: "INVALID_UPSTASH_URL",
            message: "Upstash URL missing hostname".to_string(),
        })?;
        normalize_and_verify_host(host)?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(EngineError::Validation {
                code: "INVALID_UPSTASH_URL",
                message: "Upstash base URL must not contain query string or fragment".to_string(),
            });
        }

        let trimmed_tok = token.expose_secret().trim();
        if trimmed_tok.len() < MIN_TOKEN_LEN || trimmed_tok.chars().any(char::is_whitespace) {
            return Err(EngineError::Validation {
                code: "INVALID_UPSTASH_TOKEN",
                message: format!(
                    "Upstash bearer token must be at least {MIN_TOKEN_LEN} non-whitespace bytes"
                ),
            });
        }

        let prefix = normalize_key_prefix(&key_prefix.into())?;
        let clean_base = verified_base.trim_end_matches('/');

        let cfg = Self {
            pipeline_url: format!("{clean_base}/pipeline"),
            token: SecretString::new(trimmed_tok.to_string()),
            command_timeout_ms: DEFAULT_COMMAND_TIMEOUT_MS,
            default_cache_ttl_secs: DEFAULT_CACHE_TTL_SECS,
            key_prefix: prefix,
            breaker: CircuitBreakerSettings::default(),
            cache_fail_open_on_transient: true,
            rate_limit_fail_open_on_transient: false,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u32) -> Result<Self, EngineError> {
        self.command_timeout_ms = timeout_ms;
        self.validate()?;
        Ok(self)
    }

    pub fn with_breaker(mut self, breaker: CircuitBreakerSettings) -> Result<Self, EngineError> {
        self.breaker = breaker;
        self.validate()?;
        Ok(self)
    }

    #[must_use]
    pub fn with_rate_limit_fail_open(mut self, allow_fail_open: bool) -> Self {
        self.rate_limit_fail_open_on_transient = allow_fail_open;
        self
    }

    pub fn validate(&self) -> Result<(), EngineError> {
        if !(MIN_COMMAND_TIMEOUT_MS..=MAX_COMMAND_TIMEOUT_MS).contains(&self.command_timeout_ms) {
            return Err(EngineError::Validation {
                code: "INVALID_REDIS_TIMEOUT",
                message: format!(
                    "Command timeout must be between {MIN_COMMAND_TIMEOUT_MS} and {MAX_COMMAND_TIMEOUT_MS} ms"
                ),
            });
        }
        if self.default_cache_ttl_secs == 0 {
            return Err(EngineError::Validation {
                code: "INVALID_CACHE_TTL",
                message: "Default cache TTL must exceed 0 seconds".to_string(),
            });
        }
        self.breaker.validate()
    }
}

pub fn normalize_key_prefix(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(EngineError::Validation {
            code: "INVALID_KEY_PREFIX",
            message: "Redis key prefix must be 1..=64 bytes".to_string(),
        });
    }
    if trimmed.contains("..")
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_KEY_PREFIX",
            message: "Redis key prefix contains illegal whitespace, slash, or traversal".to_string(),
        });
    }
    if trimmed.ends_with(':') {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("{trimmed}:"))
    }
}
