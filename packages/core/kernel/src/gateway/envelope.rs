//! Pre-parse HTTP request envelope guards: header duplication smuggling defense,
//! Worker-RAM byte caps, O(n) allocation-free JSON depth/token scanner, and credential query scrubbing.

use crate::types::EngineError;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug)]
pub struct RequestEnvelopeLimits {
    pub max_headers: usize,
    pub max_body_bytes: usize,
    pub max_json_depth: usize,
    pub max_json_tokens: usize,
    pub max_json_string_bytes: usize,
}

impl Default for RequestEnvelopeLimits {
    fn default() -> Self {
        Self {
            max_headers: 64,
            max_body_bytes: 1_572_864, // 1.5 MiB default Admin/API JSON cap
            max_json_depth: 16,
            max_json_tokens: 4_096,
            max_json_string_bytes: 65_536,
        }
    }
}

pub struct RequestEnvelopePolicy;

impl RequestEnvelopePolicy {
    /// Rejects header flooding, CL/TE smuggling, duplicate security headers, and oversized Content-Length
    /// before reading request body bytes or running KDF/HMAC work.
    pub fn validate_headers(
        headers: &[(String, String)],
        content_length_declared: Option<usize>,
        limits: &RequestEnvelopeLimits,
    ) -> Result<(), EngineError> {
        if headers.len() > limits.max_headers {
            return Err(EngineError::Validation {
                code: "TOO_MANY_HEADERS",
                message: format!("Header count exceeds {}", limits.max_headers),
            });
        }
        let mut seen_singleton: HashSet<String> = HashSet::with_capacity(8);
        let mut has_te = false;
        let mut has_cl = content_length_declared.is_some();

        for (k, v) in headers {
            let lower = k.trim().to_ascii_lowercase();
            if lower.is_empty()
                || lower.bytes().any(|b| b.is_ascii_control())
                || v.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
            {
                return Err(EngineError::Validation {
                    code: "MALFORMED_HEADER",
                    message: "Header contains control or CRLF bytes".to_string(),
                });
            }
            if matches!(
                lower.as_str(),
                "content-type" | "content-length" | "host" | "authorization" | "cookie"
            ) && !seen_singleton.insert(lower.clone())
            {
                return Err(EngineError::Validation {
                    code: "DUPLICATE_CRITICAL_HEADER",
                    message: format!("Duplicate singleton header '{lower}' blocked"),
                });
            }
            if lower == "transfer-encoding" {
                has_te = true;
            }
            if lower == "content-length" {
                has_cl = true;
                let parsed = v.trim().parse::<usize>().map_err(|_| EngineError::Validation {
                    code: "INVALID_CONTENT_LENGTH",
                    message: "Malformed Content-Length header".to_string(),
                })?;
                if parsed > limits.max_body_bytes {
                    return Err(EngineError::Validation {
                        code: "PAYLOAD_TOO_LARGE",
                        message: format!(
                            "Payload length {parsed} exceeds limit of {} bytes",
                            limits.max_body_bytes
                        ),
                    });
                }
            }
        }
        if has_te && has_cl {
            return Err(EngineError::Validation {
                code: "REQUEST_SMUGGLING_BLOCKED",
                message: "Simultaneous Transfer-Encoding and Content-Length headers forbidden".to_string(),
            });
        }
        if let Some(cl) = content_length_declared
            && cl > limits.max_body_bytes
        {
            return Err(EngineError::Validation {
                code: "PAYLOAD_TOO_LARGE",
                message: format!("Payload length {cl} exceeds limit of {} bytes", limits.max_body_bytes),
            });
        }
        Ok(())
    }
}

/// Scans raw JSON bytes in a single O(n) allocation-free pass to enforce max size, nesting depth,
/// structural token count, and string literal length BEFORE calling `serde_json`.
pub fn precheck_json_bytes(
    body: &[u8],
    max_body_bytes: usize,
    max_depth: usize,
    max_tokens: usize,
    max_string_bytes: usize,
) -> Result<(), EngineError> {
    if body.len() > max_body_bytes {
        return Err(EngineError::Validation {
            code: "PAYLOAD_TOO_LARGE",
            message: format!("JSON body {} bytes exceeds max {}", body.len(), max_body_bytes),
        });
    }

    let mut depth: usize = 0;
    let mut tokens: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut string_len: usize = 0;

    for &b in body {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
                string_len = 0;
                continue;
            }
            string_len = string_len.saturating_add(1);
            if string_len > max_string_bytes {
                return Err(EngineError::Validation {
                    code: "JSON_STRING_TOO_LARGE",
                    message: format!("JSON string exceeds {max_string_bytes} bytes"),
                });
            }
            continue;
        }

        match b {
            b'{' | b'[' => {
                depth = depth.saturating_add(1);
                tokens = tokens.saturating_add(1);
                if depth > max_depth {
                    return Err(EngineError::Validation {
                        code: "JSON_DEPTH_EXCEEDED",
                        message: format!("JSON nesting depth exceeds {max_depth}"),
                    });
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                tokens = tokens.saturating_add(1);
            }
            b',' | b':' => {
                tokens = tokens.saturating_add(1);
            }
            b'"' => {
                in_string = true;
                escaped = false;
                string_len = 0;
                tokens = tokens.saturating_add(1);
            }
            _ => {}
        }

        if tokens > max_tokens {
            return Err(EngineError::Validation {
                code: "JSON_TOKEN_BUDGET_EXCEEDED",
                message: format!("JSON structural complexity exceeds {max_tokens} tokens"),
            });
        }
    }
    Ok(())
}

/// Strips credential-bearing parameters (`api_key`, `jwt`, `token`, `access_token`) from query strings.
pub fn strip_sensitive_query_params(raw_query: &str) -> String {
    let mut kept = Vec::new();
    for pair in raw_query.split('&').filter(|p| !p.is_empty()) {
        let key = pair.split('=').next().unwrap_or("").trim().to_ascii_lowercase();
        let is_secret_param = matches!(
            key.as_str(),
            "api_key" | "apikey" | "secret" | "token" | "jwt" | "access_token" | "refresh_token"
        );
        if !is_secret_param {
            kept.push(pair);
        }
    }
    kept.join("&")
}
