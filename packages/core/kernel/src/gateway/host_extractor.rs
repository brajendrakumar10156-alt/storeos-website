//! Trusted proxy host extraction, duplicate-`Host` smuggling rejection, and TLS SNI correlation.

use crate::gateway::trusted_proxy::TrustedProxyPolicy;
use crate::security::host_guard::{normalize_dns_hostname, normalize_host_with_port};
use crate::types::EngineError;
use std::net::IpAddr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEdgeHost {
    pub hostname: String,
    pub port: Option<u16>,
    pub host_with_port: String,
    pub is_forwarded: bool,
    pub is_ip_literal: bool,
}

/// Extracts and validates the effective edge hostname, honoring `X-Forwarded-Host` / RFC 7239
/// `Forwarded` strictly from trusted proxies and rejecting TLS SNI vs HTTP `Host` fronting.
pub fn extract_trusted_host(
    policy: &TrustedProxyPolicy,
    direct_peer_ip: Option<IpAddr>,
    handshake_sni: Option<&str>,
    headers: &[(String, String)],
) -> Result<ResolvedEdgeHost, EngineError> {
    let raw_hosts: Vec<&str> = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
        .collect();
    if raw_hosts.is_empty() {
        return Err(EngineError::Validation {
            code: "MISSING_HOST_HEADER",
            message: "HTTP Host header is required".to_string(),
        });
    }
    let mut parsed_hosts = Vec::with_capacity(raw_hosts.len());
    for raw in raw_hosts {
        parsed_hosts.push(normalize_host_with_port(raw)?);
    }
    let primary_host = parsed_hosts
        .first()
        .ok_or_else(|| EngineError::Validation {
            code: "MISSING_HOST_HEADER",
            message: "HTTP Host header is required".to_string(),
        })?
        .clone();
    if parsed_hosts.iter().any(|h| h != &primary_host) {
        return Err(EngineError::Forbidden {
            resource: "edge_host".to_string(),
            operation: "conflicting_duplicate_host_headers".to_string(),
        });
    }

    let peer_trusted = direct_peer_ip.is_some_and(|ip| policy.is_trusted_peer(ip));
    let mut chosen = primary_host;
    let mut is_forwarded = false;

    if peer_trusted {
        if let Some(xfh) = single_forwarded_host(headers, "x-forwarded-host")? {
            chosen = normalize_host_with_port(&xfh)?;
            is_forwarded = true;
        } else if let Some(fwd) = extract_rfc7239_host(headers)? {
            chosen = normalize_host_with_port(&fwd)?;
            is_forwarded = true;
        }
    }

    if let Some(sni_raw) = handshake_sni.map(str::trim).filter(|s| !s.is_empty()) {
        let sni_norm = normalize_dns_hostname(sni_raw)?;
        if chosen.is_ip_literal || sni_norm != chosen.hostname {
            return Err(EngineError::Forbidden {
                resource: "edge_host".to_string(),
                operation: "tls_sni_host_mismatch".to_string(),
            });
        }
    }

    Ok(ResolvedEdgeHost {
        hostname: chosen.hostname,
        port: chosen.port,
        host_with_port: chosen.host_with_port,
        is_forwarded,
        is_ip_literal: chosen.is_ip_literal,
    })
}

fn single_forwarded_host(
    headers: &[(String, String)],
    header_name: &str,
) -> Result<Option<String>, EngineError> {
    let values: Vec<&str> = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(header_name))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
        .collect();
    if values.is_empty() {
        return Ok(None);
    }
    let mut normalized_first: Option<String> = None;
    for val in values {
        if val.contains(',') {
            let parts: Vec<&str> = val.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
            let Some(first) = parts.first() else {
                continue;
            };
            let first_norm = normalize_host_with_port(first)?;
            for item in parts.iter().skip(1) {
                if normalize_host_with_port(item)? != first_norm {
                    return Err(EngineError::Forbidden {
                        resource: "edge_host".to_string(),
                        operation: "conflicting_forwarded_host".to_string(),
                    });
                }
            }
            if let Some(ref prev) = normalized_first {
                if prev != &first_norm.host_with_port {
                    return Err(EngineError::Forbidden {
                        resource: "edge_host".to_string(),
                        operation: "conflicting_forwarded_host".to_string(),
                    });
                }
            } else {
                normalized_first = Some(first_norm.host_with_port);
            }
        } else {
            let norm = normalize_host_with_port(val)?;
            if let Some(ref prev) = normalized_first {
                if prev != &norm.host_with_port {
                    return Err(EngineError::Forbidden {
                        resource: "edge_host".to_string(),
                        operation: "conflicting_forwarded_host".to_string(),
                    });
                }
            } else {
                normalized_first = Some(norm.host_with_port);
            }
        }
    }
    Ok(normalized_first)
}

fn extract_rfc7239_host(headers: &[(String, String)]) -> Result<Option<String>, EngineError> {
    let mut found: Option<String> = None;
    for (k, v) in headers {
        if !k.eq_ignore_ascii_case("forwarded") {
            continue;
        }
        for element in v.split(',') {
            for param in element.split(';') {
                let Some((pk, pv)) = param.trim().split_once('=') else {
                    continue;
                };
                if pk.trim().eq_ignore_ascii_case("host") {
                    let unquoted = pv.trim().trim_matches('"');
                    let norm = normalize_host_with_port(unquoted)?;
                    if let Some(ref prev) = found {
                        if prev != &norm.host_with_port {
                            return Err(EngineError::Forbidden {
                                resource: "edge_host".to_string(),
                                operation: "conflicting_forwarded_host".to_string(),
                            });
                        }
                    } else {
                        found = Some(norm.host_with_port);
                    }
                }
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::gateway::trusted_proxy::IpCidr;

    #[test]
    fn host_extractor_prevents_smuggling_untrusted_override_and_sni_fronting() {
        let cidr: IpCidr = "10.0.0.0/8".parse().expect("cidr");
        let policy = TrustedProxyPolicy::with_trusted_cidrs(vec![cidr]);
        let trusted_peer: IpAddr = "10.1.2.3".parse().expect("trusted");
        let untrusted_peer: IpAddr = "198.51.100.5".parse().expect("untrusted");

        // Rejects conflicting Host headers
        assert!(extract_trusted_host(
            &policy,
            Some(trusted_peer),
            None,
            &[
                ("Host".to_string(), "a.example.com".to_string()),
                ("Host".to_string(), "b.example.com".to_string()),
            ],
        )
        .is_err());

        // Ignores X-Forwarded-Host from untrusted peer
        let from_untrusted = extract_trusted_host(
            &policy,
            Some(untrusted_peer),
            None,
            &[
                ("Host".to_string(), "origin.example.com".to_string()),
                ("X-Forwarded-Host".to_string(), "spoofed.example.com".to_string()),
            ],
        )
        .expect("untrusted");
        assert_eq!(from_untrusted.hostname, "origin.example.com");
        assert!(!from_untrusted.is_forwarded);

        // Honors X-Forwarded-Host from trusted peer when SNI matches
        let from_trusted = extract_trusted_host(
            &policy,
            Some(trusted_peer),
            Some("shop.kalaindia.in"),
            &[
                ("Host".to_string(), "internal.worker".to_string()),
                ("X-Forwarded-Host".to_string(), "Shop.KalaIndia.in:8443".to_string()),
            ],
        )
        .expect("trusted");
        assert_eq!(from_trusted.hostname, "shop.kalaindia.in");
        assert_eq!(from_trusted.port, Some(8443));
        assert!(from_trusted.is_forwarded);

        // Blocks TLS SNI vs HTTP Host domain fronting
        assert!(extract_trusted_host(
            &policy,
            Some(trusted_peer),
            Some("other-tenant.com"),
            &[("Host".to_string(), "shop.kalaindia.in".to_string())],
        )
        .is_err());
    }
}
