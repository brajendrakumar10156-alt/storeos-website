//! Constant-time CSRF double-submit guard, Sec-Fetch-Site/Origin verification, and strict CORS policy.

use crate::security::auth_tokens::random_hex;
use crate::security::hmac::{compute_hmac_sha256_hex, constant_time_eq};
use crate::security::sanitize::{normalize_dns_hostname, normalize_host_with_port};
use crate::types::{EngineError, SecretString};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalOrigin {
    pub scheme: &'static str,
    pub host: String,
    pub port: u16,
}

impl CanonicalOrigin {
    pub fn to_origin_string(&self) -> String {
        let default_port = if self.scheme == "https" { 443 } else { 80 };
        if self.port == default_port {
            format!("{}://{}", self.scheme, self.host)
        } else {
            format!("{}://{}:{}", self.scheme, self.host, self.port)
        }
    }

    pub fn is_loopback(&self) -> bool {
        matches!(self.host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
    }
}

/// Strictly parses `scheme://host[:port]` (case-insensitive scheme/host, normalized default port,
/// zero paths/queries/wildcards, plain `http://` rejected unless loopback and explicitly allowed).
pub fn parse_canonical_http_origin(raw: &str, allow_http_loopback: bool) -> Option<CanonicalOrigin> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(['*', '?', '#', '@', '\\'])
        || trimmed.bytes().any(|b| b.is_ascii_control())
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let (scheme, rest, default_port) = if let Some(after) = lower.strip_prefix("https://") {
        ("https", after, 443_u16)
    } else {
        let after = lower.strip_prefix("http://")?;
        ("http", after, 80_u16)
    };
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    let parsed_host = normalize_host_with_port(rest).ok()?;
    let port = parsed_host.port.unwrap_or(default_port);
    let out = CanonicalOrigin {
        scheme,
        host: parsed_host.hostname,
        port,
    };
    if scheme == "http" && (!allow_http_loopback || !out.is_loopback()) {
        return None;
    }
    Some(out)
}

/// Enforces an explicit HTTP method allowlist (always blocking `TRACE` and `CONNECT`).
pub struct SafeHttpMethodPolicy;

impl SafeHttpMethodPolicy {
    pub fn validate_method(raw_method: &str) -> Result<&'static str, EngineError> {
        match raw_method.trim().to_ascii_uppercase().as_str() {
            "GET" => Ok("GET"),
            "HEAD" => Ok("HEAD"),
            "OPTIONS" => Ok("OPTIONS"),
            "POST" => Ok("POST"),
            "PUT" => Ok("PUT"),
            "PATCH" => Ok("PATCH"),
            "DELETE" => Ok("DELETE"),
            other => Err(EngineError::Validation {
                code: "HTTP_METHOD_NOT_ALLOWED",
                message: format!("HTTP method '{other}' is disabled by edge security policy"),
            }),
        }
    }

    pub fn is_safe(method: &str) -> bool {
        matches!(
            method.trim().to_ascii_uppercase().as_str(),
            "GET" | "HEAD" | "OPTIONS"
        )
    }
}

/// Checks browser `Sec-Fetch-Site` and `Origin` against allowed HTTPS/host[:port] origin.
pub fn verify_sec_fetch_site(
    method: &str,
    sec_fetch_site: Option<&str>,
    origin: Option<&str>,
    expected_host: &str,
) -> Result<(), EngineError> {
    verify_sec_fetch_site_strict(method, sec_fetch_site, origin, "https", expected_host, false)
}

pub fn verify_sec_fetch_site_strict(
    method: &str,
    sec_fetch_site: Option<&str>,
    origin: Option<&str>,
    expected_scheme: &str,
    expected_host: &str,
    allow_http_loopback: bool,
) -> Result<(), EngineError> {
    if SafeHttpMethodPolicy::is_safe(method) {
        return Ok(());
    }
    if let Some(site) = sec_fetch_site.map(str::trim).filter(|s| !s.is_empty())
        && site.eq_ignore_ascii_case("cross-site")
    {
        return Err(EngineError::Forbidden {
            resource: "csrf_guard".to_string(),
            operation: "cross_site_fetch_blocked".to_string(),
        });
    }
    if let Some(raw_origin) = origin.map(str::trim).filter(|s| !s.is_empty()) {
        if raw_origin.eq_ignore_ascii_case("null") {
            return Err(EngineError::Forbidden {
                resource: "csrf_guard".to_string(),
                operation: "null_origin_blocked".to_string(),
            });
        }
        let parsed_orig =
            parse_canonical_http_origin(raw_origin, allow_http_loopback).ok_or_else(|| {
                EngineError::Forbidden {
                    resource: "csrf_guard".to_string(),
                    operation: "malformed_or_insecure_origin".to_string(),
                }
            })?;
        let exp_scheme = if expected_scheme.eq_ignore_ascii_case("http") {
            "http"
        } else {
            "https"
        };
        let exp_default_port = if exp_scheme == "https" { 443 } else { 80 };
        let exp_host = normalize_host_with_port(expected_host)?;
        let expected = CanonicalOrigin {
            scheme: exp_scheme,
            host: exp_host.hostname,
            port: exp_host.port.unwrap_or(exp_default_port),
        };
        if parsed_orig != expected {
            return Err(EngineError::Forbidden {
                resource: "csrf_guard".to_string(),
                operation: "origin_host_mismatch".to_string(),
            });
        }
    }
    Ok(())
}

/// Signed double-submit CSRF token guard (`v1.<exp_secs>.<nonce>.<hmac_hex>`).
pub struct CsrfDoubleSubmitGuard {
    ttl_secs: u64,
}

impl CsrfDoubleSubmitGuard {
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            ttl_secs: ttl_secs.clamp(60, 86_400),
        }
    }

    pub fn issue_token(
        &self,
        signing_secret: &SecretString,
        session_binding: &str,
        now_secs: u64,
    ) -> Result<String, EngineError> {
        let key = signing_secret.expose_secret().as_bytes();
        if key.len() < 16 {
            return Err(EngineError::Permanent("CSRF signing key < 16 bytes".to_string()));
        }
        let exp = now_secs.saturating_add(self.ttl_secs);
        let nonce = random_hex(16)?;
        let payload = format!("v1:{exp}:{nonce}:{}", session_binding.trim());
        let mac = compute_hmac_sha256_hex(key, payload.as_bytes())?;
        Ok(format!("v1.{exp}.{nonce}.{mac}"))
    }

    pub fn verify_request(
        &self,
        method: &str,
        signing_secret: &SecretString,
        session_binding: &str,
        cookie_token: Option<&str>,
        header_token: Option<&str>,
        now_secs: u64,
    ) -> Result<(), EngineError> {
        if SafeHttpMethodPolicy::is_safe(method) {
            return Ok(());
        }
        let (Some(cookie), Some(header)) = (
            cookie_token.map(str::trim).filter(|s| !s.is_empty()),
            header_token.map(str::trim).filter(|s| !s.is_empty()),
        ) else {
            return Err(EngineError::Forbidden {
                resource: "csrf_guard".to_string(),
                operation: "missing_csrf_token".to_string(),
            });
        };
        if !constant_time_eq(cookie.as_bytes(), header.as_bytes()) {
            return Err(EngineError::Forbidden {
                resource: "csrf_guard".to_string(),
                operation: "csrf_token_mismatch".to_string(),
            });
        }
        let mut parts = cookie.splitn(4, '.');
        let (Some("v1"), Some(exp_s), Some(nonce), Some(mac)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(EngineError::Forbidden {
                resource: "csrf_guard".to_string(),
                operation: "malformed_csrf_token".to_string(),
            });
        };
        let exp = exp_s.parse::<u64>().map_err(|_| EngineError::Forbidden {
            resource: "csrf_guard".to_string(),
            operation: "malformed_csrf_expiry".to_string(),
        })?;
        if now_secs > exp {
            return Err(EngineError::Forbidden {
                resource: "csrf_guard".to_string(),
                operation: "expired_csrf_token".to_string(),
            });
        }
        let payload = format!("v1:{exp}:{nonce}:{}", session_binding.trim());
        let expected_mac = compute_hmac_sha256_hex(
            signing_secret.expose_secret().as_bytes(),
            payload.as_bytes(),
        )?;
        if !constant_time_eq(expected_mac.as_bytes(), mac.as_bytes()) {
            return Err(EngineError::Forbidden {
                resource: "csrf_guard".to_string(),
                operation: "invalid_csrf_mac".to_string(),
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorsResponsePolicy {
    pub allow_origins: Vec<String>,
    pub allow_credentials: bool,
    pub max_age_secs: u32,
}

impl CorsResponsePolicy {
    /// Builds a validated tenant CORS policy directly from verified active custom domains + extras.
    pub fn from_verified_domains(
        verified_domains: &[String],
        extra_origins: &[String],
        allow_dev_localhost: bool,
        allow_credentials: bool,
        max_age_secs: u32,
    ) -> Result<Self, EngineError> {
        let mut seen = HashSet::new();
        let mut origins = Vec::with_capacity(verified_domains.len() + extra_origins.len() + 2);
        for dom in verified_domains {
            let clean = normalize_dns_hostname(dom)?;
            let origin = format!("https://{clean}");
            if seen.insert(origin.clone()) {
                origins.push(origin);
            }
        }
        for raw in extra_origins {
            let parsed = parse_canonical_http_origin(raw, allow_dev_localhost).ok_or_else(|| {
                EngineError::Validation {
                    code: "INVALID_CORS_ORIGIN",
                    message: format!("Extra CORS origin '{raw}' must be canonical https:// (or dev localhost)"),
                }
            })?;
            let formatted = parsed.to_origin_string();
            if seen.insert(formatted.clone()) {
                origins.push(formatted);
            }
        }
        if allow_dev_localhost {
            for dev in ["http://localhost:3000", "http://127.0.0.1:3000"] {
                if seen.insert(dev.to_string()) {
                    origins.push(dev.to_string());
                }
            }
        }
        let policy = Self {
            allow_origins: origins,
            allow_credentials,
            max_age_secs,
        };
        policy.validate()?;
        Ok(policy)
    }

    pub fn validate(&self) -> Result<(), EngineError> {
        if self.allow_origins.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_CORS_ORIGINS",
                message: "CORS allow_origins cannot be empty".to_string(),
            });
        }
        for orig in &self.allow_origins {
            let trimmed = orig.trim();
            if trimmed == "**" || (trimmed != "*" && trimmed.contains('*')) {
                return Err(EngineError::Validation {
                    code: "UNSAFE_CORS_WILDCARD_PATTERN",
                    message: "Wildcard globs like '**' or '*.domain' are forbidden in CORS".to_string(),
                });
            }
            if trimmed == "*" && self.allow_credentials {
                return Err(EngineError::Validation {
                    code: "UNSAFE_CORS_WILDCARD_CREDENTIALS",
                    message: "Cannot combine wildcard CORS origin '*' with allow_credentials=true".to_string(),
                });
            }
            if trimmed.eq_ignore_ascii_case("null") {
                return Err(EngineError::Validation {
                    code: "UNSAFE_CORS_NULL_ORIGIN",
                    message: "'null' origin is forbidden in CORS policy".to_string(),
                });
            }
            if trimmed != "*" && parse_canonical_http_origin(trimmed, true).is_none() {
                return Err(EngineError::Validation {
                    code: "INVALID_CORS_ORIGIN",
                    message: format!("CORS origin '{trimmed}' must be canonical https:// (or loopback http://) with no path"),
                });
            }
        }
        Ok(())
    }

    /// Evaluates CORS headers for `request_origin`, canonicalizing scheme/host/default-port and omitting allow-origin when disallowed.
    pub fn response_headers(&self, request_origin: Option<&str>) -> Vec<(&'static str, String)> {
        let mut hdrs = vec![("Vary", "Origin".to_string())];
        let Some(orig) = request_origin.map(str::trim).filter(|s| !s.is_empty()) else {
            return hdrs;
        };
        if orig.eq_ignore_ascii_case("null") {
            return hdrs;
        }
        let Some(req_parsed) = parse_canonical_http_origin(orig, true) else {
            return hdrs;
        };
        let has_wildcard = self.allow_origins.iter().any(|c| c.trim() == "*");
        let allowed = has_wildcard
            || self.allow_origins.iter().any(|candidate| {
                parse_canonical_http_origin(candidate, true)
                    .is_some_and(|allowed_orig| allowed_orig == req_parsed)
            });
        if !allowed {
            return hdrs;
        }
        if !self.allow_credentials && has_wildcard {
            hdrs.push(("Access-Control-Allow-Origin", "*".to_string()));
        } else {
            hdrs.push(("Access-Control-Allow-Origin", req_parsed.to_origin_string()));
            if self.allow_credentials {
                hdrs.push(("Access-Control-Allow-Credentials", "true".to_string()));
            }
        }
        hdrs.push((
            "Access-Control-Allow-Methods",
            "GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS".to_string(),
        ));
        hdrs.push(("Access-Control-Max-Age", self.max_age_secs.to_string()));
        hdrs
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn sec_fetch_site_and_verified_domain_cors_enforce_scheme_port_and_vary() {
        assert!(verify_sec_fetch_site("POST", Some("same-origin"), Some("https://shop.in:443"), "shop.in").is_ok());
        assert!(verify_sec_fetch_site("POST", Some("same-origin"), Some("http://shop.in"), "shop.in").is_err());
        assert!(verify_sec_fetch_site("POST", Some("same-origin"), Some("https://shop.in:9999"), "shop.in").is_err());
        assert!(verify_sec_fetch_site("POST", Some("cross-site"), Some("https://shop.in"), "shop.in").is_err());

        let policy = CorsResponsePolicy::from_verified_domains(
            &["Kala.storeos.in".to_string(), "kalaindia.in".to_string()],
            &[],
            false,
            true,
            3600,
        )
        .expect("cors policy");
        let ok_hdrs = policy.response_headers(Some("HTTPS://KALAINDIA.IN:443"));
        assert!(ok_hdrs.iter().any(|(k, v)| *k == "Access-Control-Allow-Origin" && v == "https://kalaindia.in"));
        assert!(ok_hdrs.iter().any(|(k, v)| *k == "Access-Control-Allow-Credentials" && v == "true"));

        let bad_hdrs = policy.response_headers(Some("http://kalaindia.in"));
        assert!(!bad_hdrs.iter().any(|(k, _)| *k == "Access-Control-Allow-Origin"));
        assert!(bad_hdrs.iter().any(|(k, v)| *k == "Vary" && v == "Origin"));

        assert!(CorsResponsePolicy {
            allow_origins: vec!["**".to_string()],
            allow_credentials: false,
            max_age_secs: 60,
        }
        .validate()
        .is_err());
    }
}
