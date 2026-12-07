//! IDNA Punycode host normalization, reserved platform domain guards, path-prefix
//! canonicalization, and crawler/bot user-agent classification.

use crate::types::EngineError;
use idna::domain_to_ascii_strict;
use std::net::{IpAddr, Ipv6Addr};

pub const RESERVED_PLATFORM_ROOT: &str = "storeos.in";
pub const DEFAULT_PLATFORM_CNAME_TARGET: &str = "cname.storeos.in";
pub const DEFAULT_PLATFORM_MAIL_HOST: &str = "mail.storeos.in";
pub const DEFAULT_PLATFORM_SHOPS_TARGET: &str = "shops.storeos.in";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedHost {
    pub hostname: String,
    pub port: Option<u16>,
    pub host_with_port: String,
    pub is_ip_literal: bool,
}

/// Normalizes an HTTP `Host` header preserving an explicit non-zero port and applying strict
/// IDNA UTS-46 Punycode conversion to DNS names.
pub fn normalize_host_with_port(raw_host: &str) -> Result<NormalizedHost, EngineError> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || matches!(b, b'/' | b'\\' | b'@' | b' ' | b'*' | b','))
    {
        return Err(EngineError::Validation {
            code: "INVALID_HOST",
            message: "Host header contains empty, oversized, or unsafe characters".to_string(),
        });
    }

    if trimmed.starts_with('[') {
        let Some((inner, tail)) = trimmed.trim_start_matches('[').split_once(']') else {
            return Err(EngineError::Validation {
                code: "INVALID_HOST_HEADER",
                message: "Unclosed IPv6 bracket in Host header".to_string(),
            });
        };
        let port = if tail.is_empty() {
            None
        } else {
            let Some(p_str) = tail.strip_prefix(':') else {
                return Err(EngineError::Validation {
                    code: "INVALID_HOST_PORT",
                    message: "Malformed port suffix after IPv6 Host literal".to_string(),
                });
            };
            Some(parse_valid_port(p_str)?)
        };
        let v6 = inner.parse::<Ipv6Addr>().map_err(|_| EngineError::Validation {
            code: "INVALID_HOST_HEADER",
            message: "Invalid IPv6 literal in Host header".to_string(),
        })?;
        let hostname = format!("[{v6}]");
        let host_with_port = match port {
            Some(p) => format!("{hostname}:{p}"),
            None => hostname.clone(),
        };
        return Ok(NormalizedHost {
            hostname,
            port,
            host_with_port,
            is_ip_literal: true,
        });
    }

    let (host_only, port) = match trimmed.rsplit_once(':') {
        Some((h, p_str)) if !h.is_empty() => (h, Some(parse_valid_port(p_str)?)),
        Some(_) => {
            return Err(EngineError::Validation {
                code: "INVALID_HOST_PORT",
                message: "Malformed host or port delimiter".to_string(),
            });
        }
        None => (trimmed, None),
    };

    if let Ok(ip) = host_only.parse::<IpAddr>() {
        let hostname = ip.to_string();
        let host_with_port = match port {
            Some(p) => format!("{hostname}:{p}"),
            None => hostname.clone(),
        };
        return Ok(NormalizedHost {
            hostname,
            port,
            host_with_port,
            is_ip_literal: true,
        });
    }

    let dns_clean = normalize_dns_hostname(host_only)?;
    let host_with_port = match port {
        Some(p) => format!("{dns_clean}:{p}"),
        None => dns_clean.clone(),
    };
    Ok(NormalizedHost {
        hostname: dns_clean,
        port,
        host_with_port,
        is_ip_literal: false,
    })
}

/// Strictly validates and converts a DNS hostname to Punycode ASCII lowercase (zero ports allowed).
pub fn normalize_dns_hostname(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().trim_end_matches('.');
    if clean.is_empty()
        || clean.len() > 253
        || clean
            .bytes()
            .any(|b| b.is_ascii_control() || matches!(b, b'/' | b'\\' | b'@' | b' ' | b':' | b'*' | b'_'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_HOSTNAME",
            message: "Hostname contains illegal DNS characters, port, or wildcard".to_string(),
        });
    }
    let ascii = domain_to_ascii_strict(clean).map_err(|_| EngineError::Validation {
        code: "INVALID_HOSTNAME",
        message: "Hostname failed strict IDNA UTS-46 validation".to_string(),
    })?;
    let lower = ascii.to_ascii_lowercase();
    let valid_labels = !lower.is_empty()
        && lower.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if !valid_labels {
        return Err(EngineError::Validation {
            code: "INVALID_HOSTNAME",
            message: "Hostname labels failed DNS validation".to_string(),
        });
    }
    Ok(lower)
}

/// Shared reserved-domain blocker across `store` and `mailbox`, preventing platform host hijacks
/// while permitting `<slug>.storeos.in` strictly for controlled platform subdomain provisioning.
pub fn validate_reserved_platform_host(
    raw_host: &str,
    allow_platform_subdomain_slug: Option<&str>,
) -> Result<String, EngineError> {
    let host = normalize_dns_hostname(raw_host)?;
    if host.parse::<IpAddr>().is_ok() {
        return Err(EngineError::Validation {
            code: "INVALID_STORE_DOMAIN",
            message: "Custom store domain cannot be a raw IP address".to_string(),
        });
    }
    if !host.contains('.') {
        return Err(EngineError::Validation {
            code: "INVALID_STORE_DOMAIN",
            message: "Domain must include a valid public TLD suffix".to_string(),
        });
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".cluster.local")
        || host.starts_with("metadata.")
        || host.ends_with(".workers.dev")
        || host.ends_with(".pages.dev")
    {
        return Err(EngineError::Validation {
            code: "RESERVED_PLATFORM_DOMAIN",
            message: format!("Domain '{host}' uses a reserved or internal suffix"),
        });
    }

    if let Some(slug) = allow_platform_subdomain_slug {
        let norm_slug = slug.trim().to_ascii_lowercase();
        if !norm_slug.is_empty()
            && !matches!(
                norm_slug.as_str(),
                "www" | "api" | "admin" | "mail" | "shops" | "cname" | "cdn" | "static" | "auth" | "mcp"
            )
            && host == format!("{norm_slug}.{RESERVED_PLATFORM_ROOT}")
        {
            return Ok(host);
        }
    }

    if host == RESERVED_PLATFORM_ROOT
        || host == DEFAULT_PLATFORM_CNAME_TARGET
        || host == DEFAULT_PLATFORM_MAIL_HOST
        || host == DEFAULT_PLATFORM_SHOPS_TARGET
        || host.ends_with(&format!(".{RESERVED_PLATFORM_ROOT}"))
    {
        return Err(EngineError::Validation {
            code: "RESERVED_PLATFORM_DOMAIN",
            message: format!("Domain '{host}' is reserved by platform infrastructure"),
        });
    }

    Ok(host)
}

/// Canonicalizes a host+path route prefix (`/`, `/in`, `/us-west`). Rejects queries, traversal, and upper-case.
pub fn sanitize_route_path_prefix(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Ok("/".to_string());
    }
    if trimmed.len() > 64
        || trimmed.contains("..")
        || trimmed.contains("//")
        || trimmed.contains(['?', '#', '\\', '@', ' '])
        || trimmed.bytes().any(|b| b.is_ascii_control())
    {
        return Err(EngineError::Validation {
            code: "INVALID_PATH_PREFIX",
            message: "Route path prefix contains unsafe or invalid characters".to_string(),
        });
    }
    let stripped = trimmed.trim_start_matches('/').trim_end_matches('/');
    if stripped.is_empty() {
        return Ok("/".to_string());
    }
    let clean = stripped.to_ascii_lowercase();
    for seg in clean.split('/') {
        if seg.is_empty()
            || !seg
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            return Err(EngineError::Validation {
                code: "INVALID_PATH_PREFIX",
                message: format!("Invalid segment '{seg}' in route path prefix"),
            });
        }
    }
    Ok(format!("/{clean}"))
}

/// Identifies major search/AI crawlers so Geo-IP pricing/currency redirects never alter canonical SSR HTML.
pub fn is_crawler_user_agent(user_agent: Option<&str>) -> bool {
    let Some(ua) = user_agent else {
        return false;
    };
    let lower = ua.to_ascii_lowercase();
    [
        "googlebot",
        "bingbot",
        "slurp",
        "duckduckbot",
        "baiduspider",
        "yandexbot",
        "facebookexternalhit",
        "twitterbot",
        "linkedinbot",
        "whatsapp",
        "gptbot",
        "claudebot",
        "perplexitybot",
        "applebot",
    ]
    .iter()
    .any(|sig| lower.contains(sig))
}

fn parse_valid_port(raw: &str) -> Result<u16, EngineError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_HOST_PORT",
            message: "Malformed port in Host header".to_string(),
        });
    }
    let p = raw.parse::<u16>().map_err(|_| EngineError::Validation {
        code: "INVALID_HOST_PORT",
        message: "Port out of 1..=65535 range".to_string(),
    })?;
    if p == 0 {
        return Err(EngineError::Validation {
            code: "INVALID_HOST_PORT",
            message: "Port 0 is forbidden".to_string(),
        });
    }
    Ok(p)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn host_guard_handles_idna_ports_reserved_domains_and_prefixes() {
        let h = normalize_host_with_port("Shop.EXAMPLE.com:8443").expect("host port");
        assert_eq!(h.hostname, "shop.example.com");
        assert_eq!(h.port, Some(8443));
        assert_eq!(h.host_with_port, "shop.example.com:8443");

        let idn = normalize_dns_hostname("b\u{00fc}cher.example").expect("idna");
        assert_eq!(idn, "xn--bcher-kva.example");

        assert!(validate_reserved_platform_host("evil.storeos.in", None).is_err());
        assert!(validate_reserved_platform_host("admin.storeos.in", Some("admin")).is_err());
        assert_eq!(
            validate_reserved_platform_host("kala.storeos.in", Some("kala")).expect("platform sub"),
            "kala.storeos.in"
        );
        assert!(validate_reserved_platform_host("*.example.com", None).is_err());
        assert_eq!(sanitize_route_path_prefix("/IN/West/").expect("prefix"), "/in/west");
        assert!(sanitize_route_path_prefix("/../etc").is_err());
        assert!(is_crawler_user_agent(Some("Mozilla/5.0 (compatible; Googlebot/2.1)")));
        assert!(!is_crawler_user_agent(Some("Mozilla/5.0 Chrome/120.0")));
    }
}
