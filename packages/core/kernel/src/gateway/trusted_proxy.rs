//! Trusted proxy CIDR validation (`ipnet`), right-to-left XFF extraction, and hop-by-hop / internal header hygiene.

use crate::types::EngineError;
use ipnet::IpNet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

const CLOUDFLARE_EDGE_CIDRS: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpCidr(pub IpNet);

impl IpCidr {
    pub fn contains(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V6(v6) => {
                self.0.contains(&IpAddr::V6(v6))
                    || v6
                        .to_ipv4_mapped()
                        .is_some_and(|v4| self.0.contains(&IpAddr::V4(v4)))
            }
            IpAddr::V4(_) => self.0.contains(&ip),
        }
    }
}

impl FromStr for IpCidr {
    type Err = EngineError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        if let Ok(net) = trimmed.parse::<IpNet>() {
            return Ok(Self(net));
        }
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return Ok(Self(IpNet::from(ip)));
        }
        Err(EngineError::Validation {
            code: "INVALID_CIDR",
            message: format!("Invalid IP/CIDR address '{trimmed}'"),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct TrustedProxyPolicy {
    pub trusted_cidrs: Vec<IpCidr>,
    /// True only when running directly behind Cloudflare edge proxy (`CF-Connecting-IP`).
    pub trust_cf_connecting_ip: bool,
}

impl TrustedProxyPolicy {
    pub fn with_trusted_cidrs(cidrs: Vec<IpCidr>) -> Self {
        Self {
            trusted_cidrs: cidrs,
            trust_cf_connecting_ip: false,
        }
    }

    pub fn cloudflare_edge() -> Self {
        Self {
            trusted_cidrs: CLOUDFLARE_EDGE_CIDRS
                .iter()
                .filter_map(|raw| raw.parse::<IpCidr>().ok())
                .collect(),
            trust_cf_connecting_ip: true,
        }
    }

    pub fn is_trusted_peer(&self, peer_ip: IpAddr) -> bool {
        self.trusted_cidrs.iter().any(|c| c.contains(peer_ip))
    }
}

/// Extracts real client IP cleanly: ignores spoofed XFF/CF headers from untrusted peers, walks XFF
/// right-to-left over trusted proxy hops, and honors `CF-Connecting-IP` strictly for trusted peers.
pub fn extract_client_ip(
    policy: &TrustedProxyPolicy,
    direct_peer_ip: Option<IpAddr>,
    headers: &[(String, String)],
) -> Option<String> {
    let peer = direct_peer_ip?;
    if !policy.is_trusted_peer(peer) {
        return Some(canonical_ip_string(peer));
    }

    if policy.trust_cf_connecting_ip
        && let Some(cf_ip) = header_first(headers, "cf-connecting-ip")
        && let Ok(parsed) = cf_ip.parse::<IpAddr>()
    {
        return Some(canonical_ip_string(parsed));
    }

    if let Some(xff) = header_first(headers, "x-forwarded-for") {
        let mut hops = Vec::new();
        for part in xff.split(',') {
            let clean = part.trim();
            if let Ok(ip) = clean.parse::<IpAddr>() {
                hops.push(ip);
            }
        }
        // Walk right-to-left stopping at the first untrusted client IP.
        for ip in hops.into_iter().rev() {
            if !policy.is_trusted_peer(ip) {
                return Some(canonical_ip_string(ip));
            }
        }
    }

    if let Some(real_ip) = header_first(headers, "x-real-ip")
        && let Ok(parsed) = real_ip.parse::<IpAddr>()
        && !policy.is_trusted_peer(parsed)
    {
        return Some(canonical_ip_string(parsed));
    }

    Some(canonical_ip_string(peer))
}

/// Strips hop-by-hop headers (`Connection` CSV list + standard hop-by-hop, always preserving
/// `Content-Length` to prevent CL.0 smuggling) and internal actor/consumer spoofing headers.
pub fn strip_hop_by_hop_and_internal_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut connection_tokens: Vec<String> = Vec::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("connection") {
            for tok in v.split(',') {
                let clean = tok.trim().to_ascii_lowercase();
                if !clean.is_empty() && clean != "content-length" {
                    connection_tokens.push(clean);
                }
            }
        }
    }

    let mut out = Vec::with_capacity(headers.len());
    for (k, v) in headers {
        let lower = k.trim().to_ascii_lowercase();
        let is_hop = matches!(
            lower.as_str(),
            "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "proxy-connection"
                | "proxy"
                | "transfer-encoding"
                | "upgrade"
                | "trailer"
        ) || (lower == "te" && !v.trim().eq_ignore_ascii_case("trailers"))
            || connection_tokens.iter().any(|t| t == &lower);

        let is_internal_spoof = lower.starts_with("x-storeos-actor")
            || lower.starts_with("x-internal-")
            || lower == "x-platform-admin"
            || lower == "x-consumer-id"
            || lower == "x-consumer-groups";

        if !is_hop && !is_internal_spoof {
            out.push((k.clone(), v.clone()));
        }
    }
    out
}

/// Strips untrusted `X-Forwarded-*` / `Forwarded` headers when the peer is not a trusted proxy.
pub fn sanitize_outbound_forwarded_headers(
    policy: &TrustedProxyPolicy,
    direct_peer_ip: Option<IpAddr>,
    headers: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let peer_trusted = direct_peer_ip.is_some_and(|ip| policy.is_trusted_peer(ip));
    if peer_trusted {
        return headers;
    }
    headers
        .into_iter()
        .filter(|(k, _)| {
            let lower = k.trim().to_ascii_lowercase();
            !matches!(
                lower.as_str(),
                "x-forwarded-for"
                    | "x-forwarded-host"
                    | "x-forwarded-proto"
                    | "x-forwarded-port"
                    | "x-real-ip"
                    | "forwarded"
                    | "cf-connecting-ip"
                    | "cf-ipcountry"
                    | "true-client-ip"
            )
        })
        .collect()
}

fn header_first<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

fn canonical_ip_string(ip: IpAddr) -> String {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => Ipv6Addr::from(v6.octets()).to_string(),
        },
        IpAddr::V4(v4) => Ipv4Addr::from(v4.octets()).to_string(),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn cloudflare_edge_blocks_spoofed_headers_from_non_cloudflare_peers() {
        let cf_policy = TrustedProxyPolicy::cloudflare_edge();
        let spoof_peer: IpAddr = "203.0.113.44".parse().expect("spoof peer");
        let real_cf_peer: IpAddr = "104.16.10.2".parse().expect("cf peer");

        let spoofed_ip = extract_client_ip(
            &cf_policy,
            Some(spoof_peer),
            &[("CF-Connecting-IP".to_string(), "1.2.3.4".to_string())],
        );
        assert_eq!(spoofed_ip.as_deref(), Some("203.0.113.44"));

        let valid_ip = extract_client_ip(
            &cf_policy,
            Some(real_cf_peer),
            &[("CF-Connecting-IP".to_string(), "49.36.100.12".to_string())],
        );
        assert_eq!(valid_ip.as_deref(), Some("49.36.100.12"));

        let stripped = sanitize_outbound_forwarded_headers(
            &cf_policy,
            Some(spoof_peer),
            vec![
                ("Host".to_string(), "shop.in".to_string()),
                ("X-Forwarded-Host".to_string(), "evil.com".to_string()),
                ("CF-IPCountry".to_string(), "US".to_string()),
            ],
        );
        assert_eq!(stripped.len(), 1);
    }
}
