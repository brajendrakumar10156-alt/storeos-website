//! SSRF blockers (`validate_public_https_url`), strict `Host` header normalization,
//! CSV/Excel formula injection neutralizer, 12-digit UTR & E.164 phone validators.

use crate::types::EngineError;
use std::net::Ipv4Addr;
use url::{Host, Url};

pub fn sanitize_csv_cell(raw: &str) -> String {
    let trimmed_spaces = raw.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '\u{00A0}' | '\u{200B}' | '\u{FEFF}')
    });
    let needs_prefix = raw
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r' | '\n'))
        || trimmed_spaces
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@'));
    if needs_prefix {
        format!("'{raw}")
    } else {
        raw.to_string()
    }
}

pub fn normalize_csv_value(raw: &str) -> String {
    raw.trim_end_matches('\r').trim().to_string()
}

pub fn validate_utr_12_digits(utr: &str) -> Result<(), EngineError> {
    let trimmed = utr.trim();
    if trimmed.len() != 12 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_UTR",
            message: "UTR must be exactly 12 ASCII digits".to_string(),
        });
    }
    Ok(())
}

pub fn validate_e164_phone_basic(raw: &str) -> Result<String, EngineError> {
    let compact: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '(' | ')'))
        .collect();
    let normalized = if compact.len() == 10
        && compact.bytes().all(|b| b.is_ascii_digit())
        && matches!(compact.as_bytes().first().copied(), Some(b'6'..=b'9'))
    {
        format!("+91{compact}")
    } else {
        compact
    };
    let Some(digits) = normalized.strip_prefix('+') else {
        return Err(EngineError::Validation {
            code: "INVALID_PHONE",
            message: "Phone must be E.164 (+country) or 10-digit Indian mobile".to_string(),
        });
    };
    if !(8..=15).contains(&digits.len())
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(EngineError::Validation {
            code: "INVALID_PHONE",
            message: "Phone digits failed E.164 bounds".to_string(),
        });
    }
    Ok(normalized)
}

pub use crate::security::host_guard::{
    is_crawler_user_agent, normalize_dns_hostname, normalize_host_with_port,
    sanitize_route_path_prefix, validate_reserved_platform_host, NormalizedHost,
    DEFAULT_PLATFORM_CNAME_TARGET, DEFAULT_PLATFORM_MAIL_HOST, DEFAULT_PLATFORM_SHOPS_TARGET,
    RESERVED_PLATFORM_ROOT,
};

pub fn normalize_and_verify_host(raw_host: &str) -> Result<String, EngineError> {
    normalize_host_with_port(raw_host).map(|h| h.hostname)
}

pub fn validate_public_https_url(raw: &str) -> Result<String, EngineError> {
    validate_public_https_url_with_ports(raw, &[443])
}

/// Validates a public HTTPS URL restricting destination TCP ports to `allowed_ports`.
pub fn validate_public_https_url_with_ports(
    raw: &str,
    allowed_ports: &[u16],
) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(EngineError::Validation {
            code: "INVALID_HTTPS_URL",
            message: "Malformed or oversized HTTPS URL".to_string(),
        });
    }
    let parsed = Url::parse(trimmed).map_err(|_| EngineError::Validation {
        code: "INVALID_HTTPS_URL",
        message: "URL failed RFC-3986 parsing".to_string(),
    })?;
    if parsed.scheme() != "https" || parsed.cannot_be_a_base() {
        return Err(EngineError::Validation {
            code: "INVALID_HTTPS_URL",
            message: "URL must start strictly with https://".to_string(),
        });
    }
    if let Some(port) = parsed.port_or_known_default()
        && !allowed_ports.contains(&port)
    {
        return Err(EngineError::Validation {
            code: "SSRF_BLOCKED_PORT",
            message: format!("Destination TCP port {port} is not permitted for outbound HTTPS"),
        });
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::Validation {
            code: "SSRF_BLOCKED_URL",
            message: "URL authority invalid or contains embedded credentials".to_string(),
        });
    }

    match parsed.host() {
        Some(Host::Ipv6(_)) | None => {
            return Err(EngineError::Validation {
                code: "SSRF_BLOCKED_HOST",
                message: "Raw IPv6 literals or empty hosts are prohibited in outbound URLs"
                    .to_string(),
            });
        }
        Some(Host::Ipv4(ip)) => {
            check_public_ipv4(ip)?;
        }
        Some(Host::Domain(domain)) => {
            let host_only = domain.trim_end_matches('.').to_ascii_lowercase();
            if host_only.is_empty()
                || host_only == "localhost"
                || host_only.starts_with("metadata.")
                || host_only.ends_with(".local")
                || host_only.ends_with(".internal")
                || host_only.ends_with(".localhost")
                || host_only.ends_with(".cluster.local")
            {
                return Err(EngineError::Validation {
                    code: "SSRF_BLOCKED_HOST",
                    message: "Private/local/metadata hostnames are blocked".to_string(),
                });
            }
            if is_obfuscated_numeric_ipv4(&host_only) {
                return Err(EngineError::Validation {
                    code: "SSRF_BLOCKED_IP",
                    message: "Obfuscated numeric/hex/octal IP hosts are blocked".to_string(),
                });
            }
            if let Ok(ip) = host_only.parse::<Ipv4Addr>() {
                check_public_ipv4(ip)?;
            } else if !host_only.contains('.')
                || host_only
                    .rsplit('.')
                    .next()
                    .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
            {
                return Err(EngineError::Validation {
                    code: "SSRF_BLOCKED_HOST",
                    message: "Host must be a valid public FQDN or public IPv4".to_string(),
                });
            }
        }
    }
    Ok(trimmed.to_string())
}

/// Validates post-DNS resolved IPv4 or IPv6 addresses before opening an outbound connection.
pub fn validate_resolved_public_ip(ip: std::net::IpAddr) -> Result<(), EngineError> {
    match ip {
        std::net::IpAddr::V4(v4) => check_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                return check_public_ipv4(mapped_v4);
            }
            let [seg0, seg1, seg2, seg3, seg4, seg5, seg6, seg7] = v6.segments();
            // NAT64 well-known prefix 64:ff9b::/96 -> extract embedded IPv4
            if seg0 == 0x0064
                && seg1 == 0xff9b
                && seg2 == 0
                && seg3 == 0
                && seg4 == 0
                && seg5 == 0
            {
                let embedded = Ipv4Addr::new(
                    (seg6 >> 8) as u8,
                    (seg6 & 0xff) as u8,
                    (seg7 >> 8) as u8,
                    (seg7 & 0xff) as u8,
                );
                return check_public_ipv4(embedded);
            }
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            let is_site_local = (seg0 & 0xffc0) == 0xfec0;
            let is_doc = seg0 == 0x2001 && seg1 == 0x0db8;
            let is_discard = seg0 == 0x0100 && seg1 == 0 && seg2 == 0 && seg3 == 0;
            let is_nat64_local = seg0 == 0x0064 && seg1 == 0xff9b && seg2 == 1;
            if v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ula
                || is_link_local
                || is_site_local
                || is_doc
                || is_discard
                || is_nat64_local
            {
                return Err(EngineError::Validation {
                    code: "SSRF_BLOCKED_IP",
                    message: "Loopback, ULA, link-local, documentation, or NAT64 private IPv6 addresses are blocked".to_string(),
                });
            }
            Ok(())
        }
    }
}

/// Validates merchant-supplied outbound HTTP header names against smuggling and hop-by-hop headers.
pub fn validate_safe_outbound_header_name(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_OUTBOUND_HEADER",
            message: "Outbound header name must be 1..=64 ASCII alphanumeric, '-', or '_' bytes"
                .to_string(),
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    let blocked = matches!(
        lower.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
            | "cookie"
            | "set-cookie"
            | "forwarded"
    ) || lower.starts_with("x-forwarded-")
        || lower.starts_with("cf-")
        || lower.starts_with("x-real-")
        || lower.starts_with("x-storeos-")
        || lower.starts_with("proxy-");
    if blocked {
        return Err(EngineError::Validation {
            code: "FORBIDDEN_OUTBOUND_HEADER",
            message: format!("Header '{trimmed}' is reserved and cannot be overridden"),
        });
    }
    Ok(trimmed.to_string())
}

fn check_public_ipv4(ip: Ipv4Addr) -> Result<(), EngineError> {
    let [a, b, c, _] = ip.octets();
    let is_cgnat = a == 100 && (64..=127).contains(&b);
    let is_test_or_bench = (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113);
    let is_reserved_or_zero = a == 0 || a >= 224;
    if ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_cgnat
        || is_test_or_bench
        || is_reserved_or_zero
    {
        return Err(EngineError::Validation {
            code: "SSRF_BLOCKED_IP",
            message: "Loopback, RFC1918, CGNAT, or metadata IPs are blocked".to_string(),
        });
    }
    Ok(())
}

fn is_obfuscated_numeric_ipv4(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    if labels.is_empty() || labels.len() > 4 {
        return false;
    }
    let all_num_like = labels.iter().all(|l| {
        !l.is_empty()
            && (l.bytes().all(|b| b.is_ascii_digit())
                || l.starts_with("0x")
                || l.starts_with("0X"))
    });
    if !all_num_like {
        return false;
    }
    if labels.len() < 4 {
        return true;
    }
    labels.iter().any(|l| {
        l.starts_with("0x") || l.starts_with("0X") || (l.len() > 1 && l.starts_with('0'))
    })
}

/// Masks all characters of a phone number except its trailing 4 characters without slice panicking.
pub fn mask_phone_last4(phone: &str) -> String {
    let trimmed = phone.trim();
    let total = trimmed.chars().count();
    if total <= 4 {
        return "****".to_string();
    }
    let mask_len = total - 4;
    let mut out = String::with_capacity(trimmed.len());
    for _ in 0..mask_len {
        out.push('*');
    }
    for ch in trimmed.chars().skip(mask_len) {
        out.push(ch);
    }
    out
}

/// Masks an Indian or E.164 phone number for buyer/rider display (`+91-XXXXXX1234`, `"****"` fail-safe).
pub fn mask_india_phone_display(phone: &str) -> String {
    let trimmed = phone.trim();
    if trimmed.is_empty() {
        return "****".to_string();
    }
    let mut seen_plus_or_digit = false;
    for c in trimmed.chars() {
        if c == '+' {
            if seen_plus_or_digit {
                return "****".to_string();
            }
            seen_plus_or_digit = true;
        } else if c.is_ascii_digit() {
            seen_plus_or_digit = true;
        } else if !matches!(c, '-' | ' ' | '(' | ')') {
            return "****".to_string();
        }
    }
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    if !(8..=15).contains(&digits.len()) {
        return "****".to_string();
    }
    let last4: String = digits.chars().skip(digits.len() - 4).collect();
    format!("+91-XXXXXX{last4}")
}

/// Masks an email local-part while preserving its first scalar and domain for safe support logs.
pub fn mask_email_preview(email: &str) -> String {
    let trimmed = email.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return "***".to_string();
    };
    match local.chars().next() {
        Some(first) if !domain.is_empty() => format!("{first}***@{domain}"),
        _ => "***".to_string(),
    }
}

/// Canonicalizes an email address for anti-abuse rate limits, OTP cooldowns, opt-outs, and suppressions:
/// lowercases, strips `+subaddress` tags, maps `googlemail.com` -> `gmail.com`, and ignores `.` in Gmail local parts.
pub fn canonicalize_email_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let Some((local, domain_raw)) = lower.split_once('@') else {
        return lower;
    };
    let domain = if domain_raw == "googlemail.com" {
        "gmail.com"
    } else {
        domain_raw
    };
    let no_plus = match local.split_once('+') {
        Some((head, _)) if !head.is_empty() => head,
        _ => local,
    };
    let canonical_local = if domain == "gmail.com" {
        let stripped: String = no_plus.chars().filter(|c| *c != '.').collect();
        if stripped.is_empty() {
            no_plus.to_string()
        } else {
            stripped
        }
    } else {
        no_plus.to_string()
    };
    format!("{canonical_local}@{domain}")
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_and_sanitizers_block_private_ips_formula_injection_and_normalize_in_mobile() {
        assert_eq!(sanitize_csv_cell("  =CMD()"), "'  =CMD()");
        assert_eq!(sanitize_csv_cell(" \t=CMD()"), "' \t=CMD()");
        assert_eq!(sanitize_csv_cell("\u{00A0}=CMD()"), "'\u{00A0}=CMD()");
        assert!(normalize_and_verify_host("shop.in:99999").is_err());
        assert_eq!(
            validate_e164_phone_basic("98765-43210").expect("indian phone"),
            "+919876543210"
        );
        assert!(validate_utr_12_digits("412345678901").is_ok());
        assert!(validate_public_https_url("https://api.razorpay.com/v1/orders").is_ok());
        assert!(validate_public_https_url("https://169.254.169.254/latest/meta-data").is_err());
        assert!(validate_public_https_url("https://2130706433/").is_err());
        assert_eq!(mask_phone_last4("+919876543210"), "*********3210");
        assert_eq!(mask_phone_last4("12"), "****");
        assert_eq!(mask_email_preview("founder@shop.in"), "f***@shop.in");
        assert_eq!(mask_email_preview("invalid"), "***");

        assert_eq!(normalize_and_verify_host("[::1]:8443").expect("v6"), "[::1]");
        assert!(normalize_and_verify_host("[::1]:0").is_err());
        assert!(validate_public_https_url("https://api.razorpay.com:8443/v1/orders").is_err());
        assert!(validate_public_https_url_with_ports("https://api.razorpay.com:8443/v1/orders", &[443, 8443]).is_ok());

        let pub_v6: std::net::IpAddr = "2606:4700:4700::1111".parse().expect("pub v6");
        let loop_v6: std::net::IpAddr = "::1".parse().expect("loop v6");
        let mapped_v4: std::net::IpAddr = "::ffff:127.0.0.1".parse().expect("mapped v4");
        let ula_v6: std::net::IpAddr = "fc00::1".parse().expect("ula v6");
        assert!(validate_resolved_public_ip(pub_v6).is_ok());
        assert!(validate_resolved_public_ip(loop_v6).is_err());
        assert!(validate_resolved_public_ip(mapped_v4).is_err());
        assert!(validate_resolved_public_ip(ula_v6).is_err());

        assert!(validate_safe_outbound_header_name("X-Merchant-Sig").is_ok());
        assert!(validate_safe_outbound_header_name("Host").is_err());
        assert!(validate_safe_outbound_header_name("X-Forwarded-For").is_err());
        assert!(validate_safe_outbound_header_name("CF-Connecting-IP").is_err());
        assert!(validate_safe_outbound_header_name("Bad\r\nHeader").is_err());
    }
}
