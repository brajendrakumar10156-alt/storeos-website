//! Edge HTTP gateway security primitives (`wasm32`-portable, zero-runtime-coupling).
//!
//! Covers trusted-proxy IP extraction and hop-by-hop header stripping, pre-routing URI
//! canonicalization, request envelope & allocation-free JSON depth/token pre-scanning,
//! CSRF/CORS origin enforcement, and Worker-local rate/concurrency/budget throttling.

pub mod csrf_cors;
pub mod envelope;
pub mod host_extractor;
pub mod throttle;
pub mod trusted_proxy;
pub mod uri_norm;

pub use csrf_cors::{
    parse_canonical_http_origin, verify_sec_fetch_site, verify_sec_fetch_site_strict,
    CanonicalOrigin, CorsResponsePolicy, CsrfDoubleSubmitGuard, SafeHttpMethodPolicy,
};
pub use envelope::{
    precheck_json_bytes, strip_sensitive_query_params, RequestEnvelopeLimits,
    RequestEnvelopePolicy,
};
pub use host_extractor::{extract_trusted_host, ResolvedEdgeHost};
pub use throttle::{
    InFlightSlotGuard, InFlightTracker, InMemoryLeakyBucket, NegativeAuthCache,
    RateLimitDecision, RateLimitScopeKey, WeightedBudgetLimiter, WriteCoalescer,
};
pub use trusted_proxy::{
    extract_client_ip, sanitize_outbound_forwarded_headers, strip_hop_by_hop_and_internal_headers,
    IpCidr, TrustedProxyPolicy,
};
pub use uri_norm::{normalize_ingress_uri, CanonicalUri};

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::types::SecretString;
    use std::net::IpAddr;

    #[test]
    fn gateway_security_modules_smoke() {
        let cidr: IpCidr = "10.0.0.0/8".parse().expect("cidr");
        let policy = TrustedProxyPolicy::with_trusted_cidrs(vec![cidr]);
        let peer: IpAddr = "10.1.2.3".parse().expect("ip");
        let ip = extract_client_ip(
            &policy,
            Some(peer),
            &[(
                "X-Forwarded-For".to_string(),
                "198.51.100.7, 203.0.113.9, 10.9.9.9".to_string(),
            )],
        );
        assert_eq!(ip.as_deref(), Some("203.0.113.9"));

        let uri = normalize_ingress_uri("/api//v1/orders/", Some("page=1")).expect("canonical uri");
        assert_eq!(uri.canonical_path(), "/api/v1/orders");
        assert!(normalize_ingress_uri("/cdn/%2e%2e/etc/passwd", None).is_err());

        let deep = format!("{}{}", "[".repeat(20), "]".repeat(20));
        assert!(precheck_json_bytes(deep.as_bytes(), 4096, 16, 1024, 1024).is_err());

        let csrf = CsrfDoubleSubmitGuard::new(3600);
        let secret = SecretString::new("0123456789abcdef0123456789abcdef");
        let tok = csrf.issue_token(&secret, "sid_1", 1000).expect("tok");
        assert!(csrf
            .verify_request("POST", &secret, "sid_1", Some(&tok), Some(&tok), 1500)
            .is_ok());

        let tracker = InFlightTracker::new(1);
        let guard = tracker.try_acquire("shop_1").expect("slot 1");
        assert!(tracker.try_acquire("shop_1").is_err());
        drop(guard);
        assert!(tracker.try_acquire("shop_1").is_ok());
    }
}
