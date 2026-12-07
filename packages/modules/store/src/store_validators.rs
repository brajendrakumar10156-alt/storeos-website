//! Domain, currency, BCP-47 locale, and IANA timezone validators for stores.

use crate::models::{StoreCurrencyInput, StoreLocaleInput};
use std::collections::HashSet;
use std::net::IpAddr;
use storeos_kernel::security::sanitize::{
    normalize_and_verify_host, sanitize_route_path_prefix, validate_reserved_platform_host,
};
use storeos_kernel::types::{CurrencyCode, EngineError};

/// Normalizes and validates store currencies: zero duplicates + strictly 1 default currency.
pub fn normalize_and_validate_currencies(
    raw: &[StoreCurrencyInput],
) -> Result<Vec<(CurrencyCode, bool)>, EngineError> {
    if raw.is_empty() {
        return Ok(vec![(CurrencyCode::INR, true)]);
    }
    let mut seen = HashSet::with_capacity(raw.len());
    let mut out = Vec::with_capacity(raw.len());
    let mut default_count = 0_usize;

    for item in raw {
        let code = CurrencyCode::parse(&item.currency_code)?;
        if !seen.insert(code) {
            return Err(EngineError::Validation {
                code: "DUPLICATE_STORE_CURRENCY",
                message: format!("Duplicate currency code '{code}'"),
            });
        }
        if item.is_default {
            default_count += 1;
        }
        out.push((code, item.is_default));
    }

    if default_count != 1 {
        return Err(EngineError::Validation {
            code: "INVALID_DEFAULT_CURRENCY",
            message: "Store must designate strictly 1 default currency".to_string(),
        });
    }
    Ok(out)
}

pub fn validate_bcp47_locales(raw: &[String]) -> Result<Vec<String>, EngineError> {
    let mut seen = HashSet::with_capacity(raw.len());
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        let valid = (2..=16).contains(&trimmed.len())
            && !trimmed.starts_with('-')
            && !trimmed.ends_with('-')
            && trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !valid {
            return Err(EngineError::Validation {
                code: "INVALID_BCP47_LOCALE",
                message: format!("Locale '{item}' must be valid BCP-47 tag (e.g. en-IN, hi-IN)"),
            });
        }
        let canonical = canonicalize_bcp47(trimmed);
        if !seen.insert(canonical.clone()) {
            return Err(EngineError::Validation {
                code: "DUPLICATE_STORE_LOCALE",
                message: format!("Duplicate locale code '{canonical}'"),
            });
        }
        out.push(canonical);
    }
    Ok(out)
}

pub type NormalizedLocaleTuple = (String, String, String, bool, bool);

pub fn normalize_and_validate_locale_configs(
    configs: &[StoreLocaleInput],
) -> Result<Vec<NormalizedLocaleTuple>, EngineError> {
    if configs.is_empty() {
        return Ok(vec![(
            "en-IN".to_string(),
            "English (India)".to_string(),
            "/".to_string(),
            true,
            true,
        )]);
    }
    let tags: Vec<String> = configs.iter().map(|c| c.locale_code.clone()).collect();
    let canonical_tags = validate_bcp47_locales(&tags)?;
    let mut defaults = 0_usize;
    let mut out = Vec::with_capacity(configs.len());
    for (item, tag) in configs.iter().zip(canonical_tags) {
        if item.is_default {
            defaults += 1;
        }
        let display = item
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&tag)
            .to_string();
        let prefix = match item.url_prefix.as_deref() {
            Some(p) => sanitize_route_path_prefix(p)?,
            None => "/".to_string(),
        };
        let is_pub = item.is_published.unwrap_or(true);
        if item.is_default && !is_pub {
            return Err(EngineError::Validation {
                code: "INVALID_DEFAULT_LOCALE",
                message: "Default store locale must remain published".to_string(),
            });
        }
        out.push((tag, display, prefix, item.is_default, is_pub));
    }
    if defaults != 1 {
        return Err(EngineError::Validation {
            code: "INVALID_DEFAULT_LOCALE",
            message: "Store must designate strictly 1 default locale".to_string(),
        });
    }
    Ok(out)
}

pub(crate) fn canonicalize_bcp47(tag: &str) -> String {
    let mut parts = tag.split('-');
    let mut out = Vec::new();
    if let Some(lang) = parts.next() {
        out.push(lang.to_ascii_lowercase());
    }
    for seg in parts {
        if seg.len() == 2 {
            out.push(seg.to_ascii_uppercase());
        } else {
            out.push(seg.to_ascii_lowercase());
        }
    }
    out.join("-")
}

pub fn validate_iana_timezone(raw: &str) -> Result<String, EngineError> {
    let tz = raw.trim();
    let valid = (2..=64).contains(&tz.len())
        && !tz.starts_with('/')
        && !tz.ends_with('/')
        && !tz.contains("..")
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'));
    if !valid {
        return Err(EngineError::Validation {
            code: "INVALID_TIMEZONE",
            message: format!("Timezone '{raw}' must be a valid IANA zone identifier"),
        });
    }
    Ok(tz.to_string())
}

/// Normalizes and checks custom/primary domain (blocking raw IP, single-label, and reserved platform hosts).
pub fn validate_store_domain(raw: &str) -> Result<String, EngineError> {
    let host = normalize_and_verify_host(raw)?;
    let is_bracketed_ipv6 = host.starts_with('[') && host.ends_with(']');
    if !host.contains('.') || host.parse::<IpAddr>().is_ok() || is_bracketed_ipv6 {
        return Err(EngineError::Validation {
            code: "INVALID_CUSTOM_DOMAIN",
            message: "Store domain must be a valid DNS hostname, not a raw IP or single label"
                .to_string(),
        });
    }
    if validate_reserved_platform_host(&host, None).is_err() {
        return Err(EngineError::Validation {
            code: "RESERVED_PLATFORM_HOSTNAME",
            message: format!("Hostname '{host}' is reserved by platform infrastructure"),
        });
    }
    Ok(host)
}
