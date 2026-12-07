//! Validators: BCP-47 locales, Google Apps Script / SSRF HTTPS bridges, trusted `302` redirects,
//! and sensitive payload `[REDACTED]` scrubbers for immutable `notification_delivery_logs`.

use crate::models::BridgePresetKind;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use storeos_kernel::security::sanitize::{validate_public_https_url, validate_safe_outbound_header_name};
use storeos_kernel::types::{EngineError, SecretString};
use url::Url;

pub const GOOGLE_APPS_SCRIPT_HOST: &str = "script.google.com";
pub const GOOGLE_APPS_SCRIPT_REDIRECT_HOST: &str = "script.googleusercontent.com";

const SENSITIVE_KEYS: &[&str] = &[
    "otp",
    "otp_code",
    "code",
    "token",
    "reset_token",
    "auth_token",
    "secret",
    "password",
    "pin",
    "gift_card_code",
    "magic_link",
    "api_key",
    "auth",
    "p256dh",
    "signature",
];

pub fn validate_bcp47_locale(raw: Option<&str>) -> Result<String, EngineError> {
    let trimmed = raw.unwrap_or("en-IN").trim();
    if trimmed.is_empty()
        || trimmed.len() > 20
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(EngineError::Validation {
            code: "INVALID_LOCALE_CODE",
            message: "Locale code must be 1..=20 safe BCP-47 characters (e.g. en-IN, hi-IN)".into(),
        });
    }
    Ok(trimmed.replace('_', "-"))
}

pub fn validate_bridge_url_and_preset(
    preset: BridgePresetKind,
    raw_url: &str,
) -> Result<String, EngineError> {
    let clean = validate_public_https_url(raw_url)?;
    if preset == BridgePresetKind::GoogleAppsScriptEmail {
        let parsed = Url::parse(&clean).map_err(|_| EngineError::Validation {
            code: "INVALID_HTTPS_URL",
            message: "Malformed Google Apps Script Web App URL".into(),
        })?;
        let host = parsed.host_str().unwrap_or("");
        let path = parsed.path();
        let low_path = path.to_ascii_lowercase();
        let segs: Vec<&str> = parsed
            .path_segments()
            .map(Iterator::collect)
            .unwrap_or_default();
        let valid_deploy_id = segs.get(2).is_some_and(|dep| {
            !dep.is_empty()
                && dep
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        if !host.eq_ignore_ascii_case(GOOGLE_APPS_SCRIPT_HOST)
            || segs.len() != 4
            || segs.first().copied() != Some("macros")
            || segs.get(1).copied() != Some("s")
            || segs.get(3).copied() != Some("exec")
            || !valid_deploy_id
            || path.contains("..")
            || path.contains("/./")
            || low_path.contains("%2e")
            || low_path.contains("%2f")
            || low_path.contains("%5c")
        {
            return Err(EngineError::Validation {
                code: "INVALID_APPS_SCRIPT_URL",
                message: "GoogleAppsScriptEmail bridge URL must be https://script.google.com/macros/s/<deployment_id>/exec".into(),
            });
        }
    }
    Ok(clean)
}

/// Validates whether a bridge HTTP response (`2xx` or trusted Apps Script `302 -> script.googleusercontent.com`)
/// represents a successful delivery, failing closed on arbitrary open/private redirects.
pub fn is_trusted_bridge_delivery_response(
    preset: BridgePresetKind,
    status_code: u16,
    resp_json: &Value,
) -> Result<bool, EngineError> {
    if (200..300).contains(&status_code) {
        return Ok(true);
    }
    if preset == BridgePresetKind::GoogleAppsScriptEmail && matches!(status_code, 302 | 303) {
        let Some(loc) = resp_json
            .get("redirect_location")
            .or_else(|| resp_json.get("location"))
            .and_then(|v| v.as_str())
        else {
            return Ok(false);
        };
        let safe_redir = validate_public_https_url(loc)?;
        let parsed = Url::parse(&safe_redir).map_err(|_| EngineError::Validation {
            code: "INVALID_BRIDGE_REDIRECT",
            message: "Invalid redirect URL from bridge".into(),
        })?;
        let host = parsed.host_str().unwrap_or("");
        if host.eq_ignore_ascii_case(GOOGLE_APPS_SCRIPT_REDIRECT_HOST)
            || host.eq_ignore_ascii_case(GOOGLE_APPS_SCRIPT_HOST)
        {
            return Ok(true);
        }
        return Err(EngineError::Validation {
            code: "UNTRUSTED_BRIDGE_REDIRECT",
            message: format!("Blocked Apps Script redirect to untrusted host '{host}'"),
        });
    }
    Ok(false)
}

pub fn validate_bridge_headers(headers: &[(String, String)]) -> Result<Vec<(String, String)>, EngineError> {
    if headers.len() > 16 {
        return Err(EngineError::Validation {
            code: "TOO_MANY_CUSTOM_HEADERS",
            message: "Maximum 16 custom bridge headers permitted".into(),
        });
    }
    let mut cleaned = Vec::with_capacity(headers.len());
    for (k, v) in headers {
        let name = validate_safe_outbound_header_name(k)?;
        if v.bytes().any(|b| b < 0x20 || b == 0x7f) || v.len() > 2048 {
            return Err(EngineError::Validation {
                code: "INVALID_HEADER_VALUE",
                message: "Custom bridge header value contains forbidden control characters".into(),
            });
        }
        cleaned.push((name, v.trim().to_string()));
    }
    Ok(cleaned)
}

pub fn redact_sensitive_json(map: &Map<String, Value>, has_ephemeral_flag: bool) -> Value {
    let mut out = Map::new();
    for (k, v) in map {
        let lower = k.to_ascii_lowercase();
        let is_secret = SENSITIVE_KEYS.iter().any(|s| lower == *s)
            || lower.contains("secret")
            || lower.contains("token")
            || lower.contains("otp")
            || lower.contains("password")
            || lower.contains("magic_link")
            || lower.contains("api_key")
            || lower.contains("signature")
            || lower.contains("private_key")
            || lower.contains("passcode")
            || lower.ends_with("_code")
            || lower.ends_with("_pin")
            || lower.starts_with("pin_");
        if is_secret {
            out.insert(k.clone(), Value::String("[REDACTED]".to_string()));
        } else {
            out.insert(k.clone(), redact_value(v, has_ephemeral_flag));
        }
    }
    Value::Object(out)
}

fn redact_value(val: &Value, mask_all: bool) -> Value {
    match val {
        Value::Object(m) => redact_sensitive_json(m, mask_all),
        Value::Array(arr) => Value::Array(arr.iter().map(|i| redact_value(i, mask_all)).collect()),
        Value::String(_) | Value::Number(_) if mask_all => Value::String("[REDACTED]".to_string()),
        other => other.clone(),
    }
}

pub fn scrub_log_detail(raw: &str, ephemeral_secrets: &BTreeMap<String, SecretString>) -> String {
    let mut cleaned = raw.replace(['\r', '\n', '\0'], " ");
    for sec in ephemeral_secrets.values() {
        let s = sec.expose_secret().trim();
        if !s.is_empty() {
            cleaned = cleaned.replace(s, "[REDACTED]");
        }
    }
    cleaned.chars().take(240).collect()
}
