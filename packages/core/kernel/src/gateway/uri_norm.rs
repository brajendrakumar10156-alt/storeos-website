//! Single-pass fail-closed URI path normalization executed before routing, ACLs, cache keys, and HMAC checks.

use crate::types::EngineError;

const MAX_URI_PATH_BYTES: usize = 2_048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalUri {
    path: String,
    query: Option<String>,
}

impl CanonicalUri {
    pub fn canonical_path(&self) -> &str {
        &self.path
    }

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }
}

/// Validates and canonicalizes an inbound HTTP request path & optional raw query before routing:
/// rejects null bytes, double-encoding (`%25`), encoded separators (`%2f`, `%5c`, `\`), matrix `;`,
/// and dot traversal (`/.`, `/..`, `%2e`), while collapsing duplicate slashes and trailing `/`.
pub fn normalize_ingress_uri(
    raw_path: &str,
    raw_query: Option<&str>,
) -> Result<CanonicalUri, EngineError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') || trimmed.len() > MAX_URI_PATH_BYTES {
        return Err(EngineError::Validation {
            code: "INVALID_REQUEST_URI",
            message: "Request URI must begin with '/' and stay within 2048 bytes".to_string(),
        });
    }
    if trimmed.bytes().any(|b| b.is_ascii_control() || matches!(b, b'\\' | b' ' | b';')) {
        return Err(EngineError::Validation {
            code: "UNSAFE_REQUEST_URI",
            message: "Request URI contains control chars, backslash, or matrix delimiters".to_string(),
        });
    }

    let decoded = decode_unreserved_and_reject_smuggling(trimmed)?;
    let mut segments: Vec<&str> = Vec::new();
    for seg in decoded.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." || seg.contains("..") {
            return Err(EngineError::Validation {
                code: "URI_PATH_TRAVERSAL_BLOCKED",
                message: "Path dot-segment traversal is prohibited".to_string(),
            });
        }
        segments.push(seg);
    }

    let canonical_path = if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segments.join("/"))
    };

    let clean_query = match raw_query.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => {
            if q.len() > 4_096 || q.bytes().any(|b| b.is_ascii_control()) {
                return Err(EngineError::Validation {
                    code: "INVALID_REQUEST_QUERY",
                    message: "Query string malformed or oversized".to_string(),
                });
            }
            Some(q.to_string())
        }
        None => None,
    };

    Ok(CanonicalUri {
        path: canonical_path,
        query: clean_query,
    })
}

fn decode_unreserved_and_reject_smuggling(raw: &str) -> Result<String, EngineError> {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) else {
                return Err(EngineError::Validation {
                    code: "INVALID_REQUEST_URI",
                    message: "Truncated percent-encoding in URI".to_string(),
                });
            };
            let decoded_byte = hex_pair_to_u8(h1, h2).ok_or_else(|| EngineError::Validation {
                code: "INVALID_REQUEST_URI",
                message: "Non-hex percent-encoding in URI".to_string(),
            })?;
            // Reject null byte, double-encoding `%`, encoded slashes/backslashes, dots, or `;`.
            if decoded_byte == 0
                || decoded_byte.is_ascii_control()
                || matches!(decoded_byte, b'%' | b'/' | b'\\' | b'.' | b';')
            {
                return Err(EngineError::Validation {
                    code: "URI_SMUGGLING_BLOCKED",
                    message: "Encoded delimiter, dot-segment, or double-encoding blocked".to_string(),
                });
            }
            if is_unreserved_uri_byte(decoded_byte) {
                out.push(char::from(decoded_byte));
            } else {
                out.push('%');
                out.push(char::from(h1.to_ascii_uppercase()));
                out.push(char::from(h2.to_ascii_uppercase()));
            }
            i += 3;
        } else {
            out.push(char::from(b));
            i += 1;
        }
    }
    Ok(out)
}

fn hex_pair_to_u8(h1: u8, h2: u8) -> Option<u8> {
    let hi = (h1 as char).to_digit(16)?;
    let lo = (h2 as char).to_digit(16)?;
    u8::try_from((hi << 4) | lo).ok()
}

fn is_unreserved_uri_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'~')
}
