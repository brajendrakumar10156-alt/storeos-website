//! Pre-Ingress Edge Layer (`Kong` + `APISIX` + `Hyperswitch`):
//! Validates HTTP methods, duplicate singleton/proxy headers, `;`/`%2e` URI normalization,
//! `UUIDv7` `X-Request-Id`, `Expect: 100-continue` (`417`), and route-scoped body caps (`413`)
//! WITHOUT touching JSON bodies on `/webhooks/*` prior to HMAC verification.

use axum::body::{to_bytes, Body, Bytes};
use axum::http::request::Parts;
use storeos_kernel::gateway::csrf_cors::SafeHttpMethodPolicy;
use storeos_kernel::gateway::envelope::{precheck_json_bytes, RequestEnvelopeLimits, RequestEnvelopePolicy};
use storeos_kernel::gateway::host_extractor::{extract_trusted_host, ResolvedEdgeHost};
use storeos_kernel::gateway::trusted_proxy::{
    extract_client_ip, strip_hop_by_hop_and_internal_headers, TrustedProxyPolicy,
};
use storeos_kernel::gateway::uri_norm::{normalize_ingress_uri, CanonicalUri};
use storeos_kernel::security::auth_tokens::random_bytes;
use storeos_kernel::types::EngineError;

pub const DEFAULT_PUBLIC_BODY_LIMIT_BYTES: usize = 256 * 1024;
pub const DEFAULT_ADMIN_WEBHOOK_BODY_LIMIT_BYTES: usize = 1_048_576;

#[derive(Clone, Debug)]
pub struct PreIngressResult {
    pub method: String,
    pub canonical_uri: CanonicalUri,
    pub client_ip: String,
    pub resolved_host: ResolvedEdgeHost,
    pub request_id: String,
    pub sanitized_headers: Vec<(String, String)>,
    pub body_bytes: Bytes,
}

/// Generates an RFC 9562 UUIDv7 identifier stamped with millisecond precision for tracing.
pub fn generate_uuidv7(now_ms: i64) -> String {
    let ts_u64 = u64::try_from(now_ms.max(0)).unwrap_or(0);
    let rand = random_bytes(10).unwrap_or_else(|_| vec![0x42; 10]);
    let mut bytes = [0_u8; 16];
    let ts_bytes = ts_u64.to_be_bytes();
    if let (Some(dst), Some(src)) = (bytes.get_mut(0..6), ts_bytes.get(2..8)) {
        dst.copy_from_slice(src);
    }
    if let (Some(dst), Some(src)) = (bytes.get_mut(6..16), rand.get(0..10)) {
        dst.copy_from_slice(src);
    }
    if let Some(b6) = bytes.get_mut(6) {
        *b6 = (*b6 & 0x0F) | 0x70;
    }
    if let Some(b8) = bytes.get_mut(8) {
        *b8 = (*b8 & 0x3F) | 0x80;
    }
    let hex_str = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        hex_str.get(0..8).unwrap_or("00000000"),
        hex_str.get(8..12).unwrap_or("0000"),
        hex_str.get(12..16).unwrap_or("7000"),
        hex_str.get(16..20).unwrap_or("8000"),
        hex_str.get(20..32).unwrap_or("000000000000")
    )
}

pub fn max_body_bytes_for_path(path: &str, public_cap: usize, admin_webhook_cap: usize) -> usize {
    if path.starts_with("/admin") || path.starts_with("/platform") || path.starts_with("/webhooks") {
        admin_webhook_cap
    } else {
        public_cap
    }
}

struct CollectedHeaders {
    pairs: Vec<(String, String)>,
    cl_declared: Option<usize>,
    content_type: Option<String>,
}

fn collect_headers(parts: &Parts) -> Result<CollectedHeaders, EngineError> {
    let mut pairs = Vec::with_capacity(parts.headers.len());
    let mut cl_declared = None;
    let mut expect_100 = false;
    let mut xfp_seen = 0_u8;
    let mut content_type: Option<String> = None;

    for (name, val) in &parts.headers {
        let val_str = val.to_str().map_err(|_| EngineError::Validation {
            code: "MALFORMED_HEADER",
            message: format!("Header '{}' contains non-UTF8 bytes", name.as_str()),
        })?;
        let lower = name.as_str().to_ascii_lowercase();
        if lower == "x-forwarded-proto" {
            xfp_seen = xfp_seen.saturating_add(1);
            if xfp_seen > 1 {
                return Err(EngineError::Validation {
                    code: "DUPLICATE_CRITICAL_HEADER",
                    message: "Duplicate singleton header 'x-forwarded-proto' blocked".to_string(),
                });
            }
        }
        if lower == "expect" && val_str.to_ascii_lowercase().contains("100-continue") {
            expect_100 = true;
        }
        if lower == "content-length" {
            cl_declared = Some(val_str.trim().parse::<usize>().map_err(|_| {
                EngineError::Validation {
                    code: "INVALID_CONTENT_LENGTH",
                    message: "Malformed Content-Length header".to_string(),
                }
            })?);
        }
        if lower == "content-type" {
            content_type = Some(val_str.trim().to_ascii_lowercase());
        }
        pairs.push((name.as_str().to_string(), val_str.to_string()));
    }

    if expect_100 {
        return Err(EngineError::Validation {
            code: "EXPECTATION_FAILED",
            message: "Expect: 100-continue is unsupported at the edge".to_string(),
        });
    }

    Ok(CollectedHeaders {
        pairs,
        cl_declared,
        content_type,
    })
}

fn sanitize_inbound_request_id(headers: &[(String, String)], now_ms: i64) -> String {
    if let Some((_, raw)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("x-request-id")) {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 64
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return trimmed.to_string();
        }
    }
    generate_uuidv7(now_ms)
}

pub async fn inspect_and_buffer_request(
    parts: &Parts,
    body: Body,
    proxy_policy: &TrustedProxyPolicy,
    public_cap: usize,
    admin_webhook_cap: usize,
    now_ms: i64,
) -> Result<PreIngressResult, (String, EngineError)> {
    let raw_pairs_peek: Vec<(String, String)> = parts
        .headers
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.as_str().to_string(), s.to_string())))
        .collect();
    let req_id = sanitize_inbound_request_id(&raw_pairs_peek, now_ms);

    let result = async {
        let method = SafeHttpMethodPolicy::validate_method(parts.method.as_str())?.to_string();
        let canonical_uri = normalize_ingress_uri(parts.uri.path(), parts.uri.query())?;
        let max_bytes = max_body_bytes_for_path(
            canonical_uri.canonical_path(),
            public_cap,
            admin_webhook_cap,
        );

        let CollectedHeaders {
            pairs: raw_headers,
            cl_declared,
            content_type,
        } = collect_headers(parts)?;
        let limits = RequestEnvelopeLimits {
            max_body_bytes: max_bytes,
            ..RequestEnvelopeLimits::default()
        };
        RequestEnvelopePolicy::validate_headers(&raw_headers, cl_declared, &limits)?;

        let resolved_host = extract_trusted_host(proxy_policy, None, None, &raw_headers)?;
        let client_ip = extract_client_ip(proxy_policy, None, &raw_headers)
            .unwrap_or_else(|| "127.0.0.1".to_string());

        let clean_headers = strip_hop_by_hop_and_internal_headers(&raw_headers);
        let bytes = to_bytes(body, max_bytes)
            .await
            .map_err(|_| EngineError::Validation {
                code: "PAYLOAD_TOO_LARGE",
                message: format!("Request body exceeds route ceiling of {max_bytes} bytes"),
            })?;
        if bytes.len() > max_bytes {
            return Err(EngineError::Validation {
                code: "PAYLOAD_TOO_LARGE",
                message: format!("Request body exceeds route ceiling of {max_bytes} bytes"),
            });
        }

        let is_webhook = canonical_uri.canonical_path().starts_with("/webhooks");
        let is_json = content_type
            .as_deref()
            .is_some_and(|ct| ct.starts_with("application/json"));
        if !is_webhook && is_json && !bytes.is_empty() {
            precheck_json_bytes(
                &bytes,
                max_bytes,
                limits.max_json_depth,
                limits.max_json_tokens,
                limits.max_json_string_bytes,
            )?;
        }

        Ok(PreIngressResult {
            method,
            canonical_uri,
            client_ip,
            resolved_host,
            request_id: req_id.clone(),
            sanitized_headers: clean_headers,
            body_bytes: bytes,
        })
    }
    .await;

    result.map_err(|err| (req_id, err))
}
