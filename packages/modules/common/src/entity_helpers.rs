//! Shared entity normalization, SQL safety, metadata, XSS sanitization, and swatch contrast helpers.

use crate::validators::{require_non_empty, validate_clean_metadata};
use serde_json::{Map, Value};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{Actor, EngineError};

pub fn clean_metadata_map(
    raw: Option<Map<String, Value>>,
) -> Result<(Map<String, Value>, String), EngineError> {
    match raw {
        None => Ok((Map::new(), "{}".to_string())),
        Some(map) => {
            let val = validate_clean_metadata(&map, "INVALID_METADATA")?;
            let json =
                serde_json::to_string(&val).map_err(|e| EngineError::Permanent(e.to_string()))?;
            let obj = val.as_object().cloned().unwrap_or_default();
            Ok((obj, json))
        }
    }
}

pub fn merge_clean_metadata(
    raw: Option<Map<String, Value>>,
    existing: Map<String, Value>,
) -> Result<(Map<String, Value>, String), EngineError> {
    match raw {
        Some(m) => clean_metadata_map(Some(m)),
        None => {
            let json = serde_json::to_string(&existing)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            Ok((existing, json))
        }
    }
}

pub fn actor_label_for_audit(actor: &Actor) -> String {
    match actor {
        Actor::PlatformAdmin { user_id } => format!("platform_admin:{user_id}"),
        Actor::MerchantMember { user_id, .. } => format!("member:{user_id}"),
        Actor::SecretApiKey { key_id, .. } => format!("api_key:{key_id}"),
        Actor::PublishableStorefront {
            customer_id: Some(cid),
            ..
        } => format!("customer:{cid}"),
        Actor::PublishableStorefront { key_id, .. } => format!("storefront:{key_id}"),
        Actor::WebhookVerifier { provider, .. } => format!("webhook:{provider}"),
        Actor::Rider { rider_id, .. } => format!("rider:{rider_id}"),
        Actor::SystemJob { job_name, .. } => format!("job:{job_name}"),
    }
}

pub fn normalize_sku(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed.is_empty()
        || trimmed.len() > 96
        || trimmed.bytes().any(|b| {
            !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
        })
    {
        return Err(EngineError::Validation {
            code: "INVALID_SKU",
            message: "SKU must be 1..=96 safe ASCII characters (A-Z, 0-9, -, _, ., /)".to_string(),
        });
    }
    Ok(trimmed)
}

pub fn normalize_optional_clean(
    raw: Option<String>,
    code: &'static str,
    label: &str,
    max_len: usize,
) -> Result<Option<String>, EngineError> {
    match raw {
        None => Ok(None),
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            Ok(Some(require_non_empty(trimmed, code, label, max_len)?))
        }
    }
}

pub fn validate_country_iso2_opt(raw: Option<String>) -> Result<Option<String>, EngineError> {
    let Some(val) = raw else { return Ok(None) };
    let up = val.trim().to_ascii_uppercase();
    if up.is_empty() {
        return Ok(None);
    }
    if up.len() != 2 || !up.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err(EngineError::Validation {
            code: "INVALID_COUNTRY_CODE",
            message: "Country code must be 2 ISO-3166 ASCII letters".to_string(),
        });
    }
    Ok(Some(up))
}

pub fn validate_hs_code_opt(raw: Option<String>) -> Result<Option<String>, EngineError> {
    let Some(val) = raw else { return Ok(None) };
    let clean: String = val.trim().chars().collect();
    if clean.is_empty() {
        return Ok(None);
    }
    if clean.len() < 4
        || clean.len() > 12
        || !clean.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return Err(EngineError::Validation {
            code: "INVALID_HS_CODE",
            message: "HS/HSN code must be 4..=12 digits or dots".to_string(),
        });
    }
    Ok(Some(clean))
}

pub fn escape_like_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.trim().chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

pub async fn table_exists(store: &dyn SqlStore, table_name: &str) -> Result<bool, EngineError> {
    let row = store
        .query_one_opt(
            "SELECT 1 AS present FROM sqlite_master WHERE type = 'table' AND name = ? LIMIT 1",
            vec![table_name.into()],
        )
        .await?;
    Ok(row.is_some())
}

pub fn validate_hex_color_opt(raw: Option<String>) -> Result<Option<String>, EngineError> {
    let Some(val) = raw else { return Ok(None) };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let hex_body = trimmed.strip_prefix('#').ok_or_else(|| EngineError::Validation {
        code: "INVALID_HEX_COLOR",
        message: "Hex color must start with '#' (#RGB or #RRGGBB)".to_string(),
    })?;
    if !hex_body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(EngineError::Validation {
            code: "INVALID_HEX_COLOR",
            message: "Hex color contains non-hex characters".to_string(),
        });
    }
    let expanded = match hex_body.len() {
        3 => {
            let mut buf = String::with_capacity(7);
            buf.push('#');
            for ch in hex_body.chars() {
                let up = ch.to_ascii_uppercase();
                buf.push(up);
                buf.push(up);
            }
            buf
        }
        6 => format!("#{}", hex_body.to_ascii_uppercase()),
        _ => {
            return Err(EngineError::Validation {
                code: "INVALID_HEX_COLOR",
                message: "Hex color must be 3 or 6 hex digits".to_string(),
            });
        }
    };
    Ok(Some(expanded))
}

/// Computes an accessible foreground ink (`#111111` or `#FFFFFF`) using integer sRGB luminance weighting.
pub fn recommend_wcag_ink_for_hex(hex: &str) -> &'static str {
    let body = hex.trim().strip_prefix('#').unwrap_or("");
    let parse_byte = |range: core::ops::Range<usize>| -> u32 {
        body.get(range)
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .unwrap_or(0)
    };
    let (r, g, b) = if body.len() == 6 {
        (parse_byte(0..2), parse_byte(2..4), parse_byte(4..6))
    } else {
        (0, 0, 0)
    };
    // Perceived luma numerator (BT.709 integer approx on 0..255_000 scale; threshold 145_000 favors dark ink on pastels).
    let luma = 212 * r + 715 * g + 72 * b;
    if luma >= 145_000 { "#111111" } else { "#FFFFFF" }
}

/// Strips dangerous HTML tags/attributes (`<script>`, `<iframe>`, `on*=`, `javascript:`) and returns `(clean_html, plain_teaser)`.
pub fn sanitize_html_fragment(raw: &str, max_bytes: usize) -> Result<(String, String), EngineError> {
    let trimmed = raw.trim();
    if trimmed.len() > max_bytes {
        return Err(EngineError::Validation {
            code: "INVALID_DESCRIPTION_SIZE",
            message: format!("HTML description must be <= {max_bytes} bytes"),
        });
    }
    let mut clean = trimmed.to_string();
    loop {
        let prev = clean.clone();
        for tag in ["script", "style", "iframe", "object", "embed", "svg"] {
            clean = strip_tag_block(&clean, tag);
        }
        if clean == prev {
            break;
        }
    }
    clean = strip_inline_event_handlers(&clean);
    clean = neutralize_dangerous_schemes(&clean);
    let teaser = derive_plain_teaser(&clean, 240);
    Ok((clean, teaser))
}

fn strip_tag_block(input: &str, tag_lower: &str) -> String {
    let open = format!("<{tag_lower}");
    let close = format!("</{tag_lower}>");
    let mut out = input.to_string();
    let mut from = 0usize;
    loop {
        let lower = out.to_ascii_lowercase();
        let Some(rel_start) = lower.get(from..).and_then(|s| s.find(&open)) else {
            break;
        };
        let start = from + rel_start;
        let next_b = lower.as_bytes().get(start + open.len()).copied();
        if !matches!(next_b, Some(b' ' | b'>' | b'/' | b'\t' | b'\r' | b'\n')) {
            from = start + open.len();
            continue;
        }
        let after = lower.get(start..).unwrap_or("");
        let end = if let Some(rel_close) = after.find(&close) {
            start + rel_close + close.len()
        } else if let Some(rel_self) = after.find("/>") {
            start + rel_self + 2
        } else if let Some(rel_gt) = after.find('>') {
            start + rel_gt + 1
        } else {
            out.len()
        };
        if out.is_char_boundary(start) && out.is_char_boundary(end) {
            out.replace_range(start..end, "");
            from = start;
        } else {
            break;
        }
    }
    out
}

fn strip_inline_event_handlers(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut inside_tag = false;
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or_default();
        if b == b'<' {
            inside_tag = true;
        } else if b == b'>' {
            inside_tag = false;
        }
        if inside_tag && is_event_attr_at(input, i) {
            i = skip_attr_assignment(input, i);
            continue;
        }
        if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
            result.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    result
}

fn is_event_attr_at(s: &str, idx: usize) -> bool {
    let prev = idx.checked_sub(1).and_then(|p| s.as_bytes().get(p).copied());
    if !matches!(prev, Some(b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'/')) {
        return false;
    }
    let slice = s.get(idx..).unwrap_or("");
    let lower = slice.get(..slice.len().min(32)).unwrap_or(slice).to_ascii_lowercase();
    if !lower.starts_with("on") {
        return false;
    }
    let mut seen_alpha = 0usize;
    for b in lower.bytes().skip(2) {
        if b.is_ascii_alphabetic() {
            seen_alpha += 1;
        } else if matches!(b, b'=' | b' ' | b'\t') {
            return seen_alpha >= 2;
        } else {
            return false;
        }
    }
    false
}

fn skip_attr_assignment(s: &str, start: usize) -> usize {
    let mut i = start;
    let bytes = s.as_bytes();
    while let Some(&b) = bytes.get(i) {
        if b == b'=' {
            i += 1;
            break;
        }
        if b == b'>' {
            return i;
        }
        i += 1;
    }
    while let Some(&b) = bytes.get(i) {
        if !matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            break;
        }
        i += 1;
    }
    if let Some(&q) = bytes.get(i)
        && (q == b'"' || q == b'\'')
    {
        i += 1;
        while let Some(&b) = bytes.get(i) {
            i += 1;
            if b == q {
                return i;
            }
        }
        return bytes.len();
    }
    while let Some(&b) = bytes.get(i) {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'>') {
            break;
        }
        i += 1;
    }
    i
}

fn neutralize_dangerous_schemes(input: &str) -> String {
    let mut out = input.to_string();
    for needle in [
        "javascript:",
        "vbscript:",
        "data:text/html",
        "data:image/svg+xml",
    ] {
        loop {
            let lower = out.to_ascii_lowercase();
            let Some(pos) = lower.find(needle) else { break };
            let end = pos + needle.len();
            if out.is_char_boundary(pos) && out.is_char_boundary(end) {
                out.replace_range(pos..end, "blocked:");
            } else {
                break;
            }
        }
    }
    out
}

fn derive_plain_teaser(clean_html: &str, max_chars: usize) -> String {
    let mut plain = String::with_capacity(clean_html.len().min(max_chars + 16));
    let mut in_tag = false;
    let mut prev_space = true;
    for ch in clean_html.chars() {
        if ch == '<' {
            in_tag = true;
            if !prev_space {
                plain.push(' ');
                prev_space = true;
            }
            continue;
        }
        if ch == '>' {
            in_tag = false;
            continue;
        }
        if in_tag || ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                plain.push(' ');
                prev_space = true;
            }
        } else {
            plain.push(ch);
            prev_space = false;
        }
    }
    let trimmed = plain.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    trimmed.chars().take(max_chars).collect::<String>().trim_end().to_string()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn html_sanitizer_strips_xss_and_derives_teaser() {
        let (clean, teaser) = sanitize_html_fragment(
            "<p onclick=\"alert(1)\">Soft <strong>Cotton</strong> Kurta</p><scri<script></script>pt>xss()</script><img/onerror=\"evil()\" src=\"data:image/svg+xml,<svg/>\"><script>evil()</script><a href=\"JavaScript:void(0)\">Link</a>",
            4096,
        )
        .expect("sanitize");
        let lower = clean.to_ascii_lowercase();
        assert!(!lower.contains("<script"));
        assert!(!lower.contains("onclick"));
        assert!(!lower.contains("onerror"));
        assert!(!lower.contains("javascript:"));
        assert!(!lower.contains("data:image/svg+xml"));
        assert_eq!(teaser, "Soft Cotton Kurta Link");
    }

    #[test]
    fn hex_color_and_contrast_work() {
        assert_eq!(
            validate_hex_color_opt(Some(" #abc ".into())).expect("hex"),
            Some("#AABBCC".into())
        );
        assert_eq!(recommend_wcag_ink_for_hex("#FFFFFF"), "#111111");
        assert_eq!(recommend_wcag_ink_for_hex("#1A1A1A"), "#FFFFFF");
    }
}
