//! Shared input/storage validators: slug, email, B2 key, CDN origin stripping, XML/CSV escaping.

use serde_json::{Map, Value};
use std::collections::HashSet;
use storeos_kernel::security::sanitize::{
    normalize_and_verify_host, sanitize_csv_cell, validate_public_https_url,
};
use storeos_kernel::types::{
    reject_pci_or_bank_json, EngineError, PageSize, Paise, TypedId, UlidId, MAX_OFFSET,
};

const BLOCKED_METADATA_SECRET_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "api_secret",
    "secret_key",
    "secretkey",
    "access_token",
    "refresh_token",
    "client_secret",
    "private_key",
    "webhook_secret",
    "capi_token",
    "meta_capi_token",
    "tiktok_token",
    "authorization",
    "bearer_token",
    "password",
];

pub fn require_non_empty(
    raw: &str,
    code: &'static str,
    label: &str,
    max_len: usize,
) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(EngineError::Validation {
            code,
            message: format!("{label} must be 1..={max_len} characters"),
        });
    }
    Ok(trimmed.to_string())
}

pub fn sanitize_slug(raw: &str, code: &'static str, max_len: usize) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
        return Err(EngineError::Validation {
            code,
            message: "Slug cannot contain path separators or traversal".to_string(),
        });
    }
    let mut slug = String::with_capacity(trimmed.len());
    let mut prev_dash = true;
    for ch in trimmed.chars() {
        let low = ch.to_ascii_lowercase();
        if low.is_ascii_alphanumeric() {
            slug.push(low);
            prev_dash = false;
        } else if (low == '-' || low == '_' || low.is_whitespace()) && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let cleaned = slug.trim_matches('-').to_string();
    if cleaned.is_empty() || cleaned.len() > max_len {
        return Err(EngineError::Validation {
            code,
            message: format!("Slug must resolve to 1..={max_len} URL-safe chars"),
        });
    }
    Ok(cleaned)
}

pub fn validate_email_basic(raw: &str, code: &'static str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_lowercase();
    let (local, domain) = clean.split_once('@').ok_or_else(|| EngineError::Validation {
        code,
        message: "Email address must contain '@'".to_string(),
    })?;
    let bad_chars = clean
        .bytes()
        .any(|b| b.is_ascii_control() || matches!(b, b' ' | b'<' | b'>' | b'"' | b'\''));
    if bad_chars
        || local.is_empty()
        || domain.len() < 3
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains('@')
    {
        return Err(EngineError::Validation {
            code,
            message: "Email address format is invalid".to_string(),
        });
    }
    Ok(clean)
}

pub fn validate_non_negative_paise(val: Paise, code: &'static str) -> Result<i64, EngineError> {
    if val.0 < 0 {
        return Err(EngineError::Validation {
            code,
            message: "Monetary amount cannot be negative".to_string(),
        });
    }
    val.as_d1_safe_i64()
}

fn has_unsafe_path_or_encoded_traversal(trimmed: &str) -> bool {
    if trimmed.contains("..")
        || trimmed.contains("//")
        || trimmed.contains(';')
        || trimmed.bytes().any(|b| {
            b.is_ascii_control() || matches!(b, b' ' | b'\\' | b'<' | b'>' | b'"' | b'\'')
        })
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.contains("%00")
        || lower.contains("%25")
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
}

pub fn sanitize_route_path(raw: &str, code: &'static str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/')
        || trimmed.len() > 240
        || has_unsafe_path_or_encoded_traversal(trimmed)
    {
        return Err(EngineError::Validation {
            code,
            message: "Route path must be a relative '/' path".to_string(),
        });
    }
    Ok(trimmed.to_string())
}

pub fn sanitize_b2_object_key(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('/')
        || has_unsafe_path_or_encoded_traversal(trimmed)
    {
        return Err(EngineError::Validation {
            code: "INVALID_B2_KEY",
            message: "Storage object key contains traversal, leading slash, or unsafe chars"
                .to_string(),
        });
    }
    Ok(trimmed.to_string())
}

pub fn normalize_cdn_url_for_storage(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let candidate_path = if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        let prefix_len = if lower.starts_with("https://") { 8 } else { 7 };
        match rest.find('/') {
            Some(idx) => trimmed.get(prefix_len + idx..).unwrap_or(trimmed),
            None => return trimmed.to_string(),
        }
    } else if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        trimmed
    } else {
        return trimmed.to_string();
    };

    if let Some(after_cdn) = candidate_path.strip_prefix("/cdn/") {
        if let Some((first, tail)) = after_cdn.split_once('/')
            && !tail.is_empty()
            && !tail.contains("..")
            && (first == "lib" || UlidId::parse(first).is_ok())
        {
            return format!("/cdn/{first}/{tail}");
        }
        return trimmed.to_string();
    }

    if let Some(after_tenants) = candidate_path.strip_prefix("/tenants/")
        && let Some((shop_seg, rest)) = after_tenants.split_once('/')
        && UlidId::parse(shop_seg).is_ok()
        && let Some(media_rel) = rest.strip_prefix("media/")
        && !media_rel.is_empty()
        && !media_rel.contains("..")
    {
        return format!("/cdn/{shop_seg}/{media_rel}");
    }

    trimmed.to_string()
}

pub fn normalize_json_media_urls_in_place(val: &mut Value) {
    match val {
        Value::String(s) => {
            if s.contains("/cdn/") || s.contains("/tenants/") {
                let norm = normalize_cdn_url_for_storage(s);
                if norm != *s {
                    *s = norm;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_json_media_urls_in_place(item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                normalize_json_media_urls_in_place(v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

pub fn sanitize_safe_image_url(raw: &str, code: &'static str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.bytes().any(|b| {
            b.is_ascii_control() || matches!(b, b'<' | b'>' | b'"' | b'\'' | b' ' | b'\\')
        })
    {
        return Err(EngineError::Validation {
            code,
            message: "Image URL contains whitespace, control bytes, or unsafe chars".to_string(),
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") {
        let _ = validate_public_https_url(trimmed)?;
        return Ok(normalize_cdn_url_for_storage(trimmed));
    }
    let allowed = trimmed.starts_with('/') && !trimmed.starts_with("//") && !trimmed.contains("..");
    if !allowed {
        return Err(EngineError::Validation {
            code,
            message: "Image URL must start with https://<host> or safe '/' path".to_string(),
        });
    }
    Ok(normalize_cdn_url_for_storage(trimmed))
}

pub fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ if !ch.is_control() => out.push(ch),
            _ => {}
        }
    }
    out
}

pub fn format_csv_row(cells: &[&str]) -> String {
    let mut out = String::new();
    for (idx, raw) in cells.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let safe = sanitize_csv_cell(raw);
        let needs_quotes = safe.contains([',', '"', '\n', '\r']);
        if needs_quotes {
            out.push('"');
            for ch in safe.chars() {
                if ch == '"' {
                    out.push('"');
                }
                out.push(ch);
            }
            out.push('"');
        } else {
            out.push_str(&safe);
        }
    }
    out.push_str("\r\n");
    out
}

/// Validates metadata JSON across modules: rejects PCI/bank fields, embedded API credentials,
/// private SSRF URLs on webhook/return callbacks, and malformed `allowed_domains`.
pub fn validate_clean_metadata(
    meta: &Map<String, Value>,
    secret_code: &'static str,
) -> Result<Value, EngineError> {
    let val = Value::Object(meta.clone());
    reject_pci_or_bank_json(&val)?;
    scan_metadata_value(&val, secret_code)?;
    Ok(val)
}

fn scan_metadata_value(val: &Value, secret_code: &'static str) -> Result<(), EngineError> {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let norm = k.trim().to_ascii_lowercase().replace('-', "_");
                if BLOCKED_METADATA_SECRET_KEYS.contains(&norm.as_str()) {
                    return Err(EngineError::Validation {
                        code: secret_code,
                        message: format!("Raw secret field '{k}' is forbidden inside metadata"),
                    });
                }
                if matches!(
                    norm.as_str(),
                    "return_url"
                        | "webhook_url"
                        | "callback_url"
                        | "redirect_url"
                        | "target_url"
                        | "endpoint_url"
                ) && let Some(url_str) = v.as_str()
                    && !url_str.trim().is_empty()
                {
                    let _ = validate_public_https_url(url_str)?;
                }
                if norm == "allowed_domains"
                    && let Some(arr) = v.as_array()
                {
                    for item in arr {
                        let host = item.as_str().ok_or_else(|| EngineError::Validation {
                            code: "INVALID_ALLOWED_DOMAIN",
                            message: "allowed_domains entries must be host strings".to_string(),
                        })?;
                        let _ = normalize_and_verify_host(host)?;
                    }
                }
                scan_metadata_value(v, secret_code)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_metadata_value(item, secret_code)?;
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with("sk_live_")
                || trimmed.starts_with("sk_test_")
                || trimmed.starts_with("rk_live_")
                || trimmed.starts_with("rzp_live_")
                || trimmed.starts_with("ghp_")
                || trimmed.starts_with("xoxb-")
            {
                return Err(EngineError::Validation {
                    code: "EMBEDDED_CREDENTIAL_FORBIDDEN",
                    message: "Credential-prefixed token cannot be stored in metadata JSON"
                        .to_string(),
                });
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    Ok(())
}

/// Shared bounded pagination normalizer respecting D1 offset limits and `PageSize` bounds.
pub fn normalize_limit_offset(
    take: Option<u32>,
    skip: u64,
    default_take: u32,
) -> Result<(PageSize, i64, i64), EngineError> {
    let page = PageSize::try_new(take.unwrap_or(default_take))?;
    let limit = i64::from(page.get());
    if skip > MAX_OFFSET {
        return Err(EngineError::Validation {
            code: "INVALID_OFFSET",
            message: format!("Offset must be <= {MAX_OFFSET}"),
        });
    }
    let offset = i64::try_from(skip).map_err(|_| EngineError::MathOverflow)?;
    Ok((page, limit, offset))
}

/// Order-preserving deduplication for phantom-typed entity IDs.
pub fn dedup_typed_ids<Tag>(ids: &[TypedId<Tag>]) -> Vec<TypedId<Tag>> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if seen.insert(id.to_string()) {
            out.push(id.clone());
        }
    }
    out
}

/// Order-preserving, trimmed non-empty string deduplication.
pub fn dedup_clean_strings(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn cdn_url_normalizer_and_validators_stay_safe() {
        let shop = UlidId::new();
        let full = format!("https://demo.storeos.in/cdn/{shop}/hero.webp");
        assert_eq!(normalize_cdn_url_for_storage(&full), format!("/cdn/{shop}/hero.webp"));
        assert!(sanitize_route_path("//evil.com/phish", "BAD_PATH").is_err());
        assert!(sanitize_route_path("/products/%2e%2e/secret", "BAD_PATH").is_err());
        assert!(sanitize_route_path("/products/%252e%252e/secret", "BAD_PATH").is_err());
        assert!(sanitize_route_path("/products/a;jsessionid=1", "BAD_PATH").is_err());
        assert!(sanitize_b2_object_key("../etc/passwd").is_err());
        assert!(sanitize_b2_object_key("shop_1/%2e%2e/secret.png").is_err());
        assert!(sanitize_b2_object_key("shop_1/img%00.png").is_err());
        assert_eq!(format_csv_row(&["=SUM(A1)", "ok"]), "'=SUM(A1),ok\r\n");
        assert!(sanitize_safe_image_url("https://127.0.0.1/ssrf.png", "BAD_IMG").is_err());
        assert!(sanitize_safe_image_url("https://cdn.shop.in/a.webp", "BAD_IMG").is_ok());
    }
}
