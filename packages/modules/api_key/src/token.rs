//! Cryptographic token generation, zero-slice redaction, salted constant-time verification,
//! and strict CORS origin sanitization for `storeos-api-key`.

use crate::models::ApiKeyType;
use std::collections::HashSet;
use storeos_kernel::security::auth_tokens::random_hex;
use storeos_kernel::security::hmac::{sha256_hex, verify_sha256_token_hex};
use storeos_kernel::security::sanitize::normalize_host_with_port;
use storeos_kernel::types::{EngineError, SecretString};

pub(crate) struct TokenMaterial {
    pub raw_token: SecretString,
    pub stored_token_or_hash: String,
    pub salt: String,
    pub lookup_sha256: String,
    pub redacted: String,
}

/// Generates a `pk_live_`/`pk_test_` public token or salted SHA-256 `sk_live_`/`sk_test_` secret key.
pub(crate) fn generate_token_material_for_env(
    key_type: ApiKeyType,
    is_live: bool,
) -> Result<TokenMaterial, EngineError> {
    let body = random_hex(32)?;
    let env_tag = if is_live { "live" } else { "test" };
    match key_type {
        ApiKeyType::Publishable => {
            let raw = format!("pk_{env_tag}_{body}");
            let redacted = redact_key(&raw);
            Ok(TokenMaterial {
                raw_token: SecretString::new(raw.clone()),
                stored_token_or_hash: raw,
                salt: String::new(),
                lookup_sha256: String::new(),
                redacted,
            })
        }
        ApiKeyType::Secret => {
            let raw = format!("sk_{env_tag}_{body}");
            let salt = random_hex(16)?;
            let digest = hash_secret_with_salt(&raw, &salt);
            let lookup_sha256 = sha256_hex(raw.as_bytes());
            let redacted = redact_key(&raw);
            Ok(TokenMaterial {
                raw_token: SecretString::new(raw),
                stored_token_or_hash: digest,
                salt,
                lookup_sha256,
                redacted,
            })
        }
    }
}

pub(crate) fn hash_secret_with_salt(raw_token: &str, salt: &str) -> String {
    sha256_hex(format!("{}:{raw_token}", salt.trim()).as_bytes())
}

pub(crate) fn verify_secret_hash_ct(
    raw_token: &SecretString,
    salt: &str,
    stored_hash: &str,
) -> Result<bool, EngineError> {
    let salted_input = format!("{}:{}", salt.trim(), raw_token.expose_secret().trim());
    Ok(verify_sha256_token_hex(&salted_input, stored_hash).is_ok())
}

/// Zero-indexing key redaction (`pk_liv***abc` / `sk_liv***xyz`).
pub fn redact_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let prefix: String = trimmed.chars().take(6).collect();
    let mut tail: Vec<char> = trimmed.chars().rev().take(3).collect();
    tail.reverse();
    let suffix: String = tail.into_iter().collect();
    format!("{prefix}***{suffix}")
}

/// Normalizes allowed browser origins (`https://...` or `http://localhost[:port]` for `pk_test_`), blocking `*` wildcards.
pub fn validate_allowed_origins(raw_origins: &[String]) -> Result<Vec<String>, EngineError> {
    validate_allowed_origins_for_env(raw_origins, false)
}

pub fn validate_allowed_origins_for_env(
    raw_origins: &[String],
    is_live: bool,
) -> Result<Vec<String>, EngineError> {
    let mut seen = HashSet::with_capacity(raw_origins.len());
    let mut clean = Vec::with_capacity(raw_origins.len());

    for raw in raw_origins {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.is_empty()
            || lower.contains('*')
            || lower.contains(['?', '#', '@', '\\'])
        {
            return Err(EngineError::Validation {
                code: "INVALID_ALLOWED_ORIGIN",
                message: format!("Origin '{raw}' cannot be empty, contain wildcards, or path/query tokens"),
            });
        }

        let (scheme, host_port) = if let Some(after) = lower.strip_prefix("https://") {
            ("https", after)
        } else if let Some(after) = lower.strip_prefix("http://") {
            if is_live {
                return Err(EngineError::Validation {
                    code: "INSECURE_ALLOWED_ORIGIN",
                    message: "Live publishable keys only allow https:// origins; use a pk_test_ key for localhost".to_string(),
                });
            }
            if after.contains('/') {
                return Err(EngineError::Validation {
                    code: "INVALID_ALLOWED_ORIGIN",
                    message: "Origin must contain scheme + host[:port] without path".to_string(),
                });
            }
            let parsed = normalize_host_with_port(after)?;
            if !matches!(parsed.hostname.as_str(), "localhost" | "127.0.0.1" | "[::1]") {
                return Err(EngineError::Validation {
                    code: "INSECURE_ALLOWED_ORIGIN",
                    message: "Plain http:// origin is allowed only for localhost/127.0.0.1/[::1]".to_string(),
                });
            }
            ("http", after)
        } else {
            return Err(EngineError::Validation {
                code: "INVALID_ALLOWED_ORIGIN",
                message: format!("Origin '{raw}' must include https:// scheme"),
            });
        };

        if host_port.contains('/') {
            return Err(EngineError::Validation {
                code: "INVALID_ALLOWED_ORIGIN",
                message: "Origin must contain scheme + host[:port] without path".to_string(),
            });
        }
        let parsed = normalize_host_with_port(host_port)?;
        let canonical = format!("{scheme}://{}", parsed.host_with_port);
        if seen.insert(canonical.clone()) {
            clean.push(canonical);
        }
    }
    Ok(clean)
}
