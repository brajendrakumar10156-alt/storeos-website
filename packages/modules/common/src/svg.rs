//! XSS-safe SVG sanitizer and deterministic `<defs>` ID hash prefixer (`0` direct indexing).

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::EngineError;

const MAX_SVG_BYTES: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedSvgResult {
    pub svg: String,
    pub hash_prefix: String,
    pub rewritten_ids: Vec<String>,
}

pub fn sanitize_and_namespace_svg(raw: &str) -> Result<SanitizedSvgResult, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SVG_BYTES {
        return Err(EngineError::Validation {
            code: "INVALID_SVG_SIZE",
            message: format!("SVG markup must be 1..={MAX_SVG_BYTES} bytes"),
        });
    }
    if !trimmed.to_ascii_lowercase().contains("<svg") {
        return Err(EngineError::Validation {
            code: "INVALID_SVG_ROOT",
            message: "Markup must contain an <svg root element".to_string(),
        });
    }

    let mut clean = strip_dangerous_elements(trimmed);
    clean = strip_event_handlers_and_js_uris(&clean);

    let full_hash = sha256_hex(clean.as_bytes());
    let short = full_hash.get(..8).unwrap_or(&full_hash);
    let prefix = format!("s{short}_");
    let ids = collect_svg_ids(&clean);
    let mut rewritten = Vec::with_capacity(ids.len());

    for id in ids {
        if id.starts_with(&prefix) {
            continue;
        }
        let next_id = format!("{prefix}{id}");
        clean = replace_id_references(&clean, &id, &next_id);
        rewritten.push(next_id);
    }

    Ok(SanitizedSvgResult {
        svg: clean,
        hash_prefix: prefix,
        rewritten_ids: rewritten,
    })
}

fn strip_dangerous_elements(input: &str) -> String {
    let mut out = input.to_string();
    loop {
        let prev = out.clone();
        for tag in [
            "script",
            "foreignobject",
            "iframe",
            "object",
            "embed",
            "animate",
            "set",
            "style",
        ] {
            out = remove_tag_blocks(&out, tag);
        }
        if out == prev {
            break;
        }
    }
    out
}

fn remove_tag_blocks(input: &str, tag_lower: &str) -> String {
    let open_pat = format!("<{tag_lower}");
    let close_pat = format!("</{tag_lower}>");
    let mut current = input.to_string();
    let mut search_from = 0usize;
    loop {
        let lower = current.to_ascii_lowercase();
        let Some(rel_start) = lower.get(search_from..).and_then(|s| s.find(&open_pat)) else {
            break;
        };
        let start = search_from + rel_start;
        let next_ch = lower.as_bytes().get(start + open_pat.len()).copied();
        if !matches!(next_ch, Some(b' ' | b'>' | b'/' | b'\t' | b'\r' | b'\n')) {
            search_from = start + open_pat.len();
            continue;
        }
        let Some(after_start) = lower.get(start..) else {
            break;
        };
        let end = if let Some(rel_close) = after_start.find(&close_pat) {
            start + rel_close + close_pat.len()
        } else if let Some(rel_self) = after_start.find("/>") {
            start + rel_self + 2
        } else if let Some(rel_gt) = after_start.find('>') {
            let after_open = start + rel_gt + 1;
            if let Some(rel_close2) = lower.get(after_open..).and_then(|s| s.find(&close_pat)) {
                after_open + rel_close2 + close_pat.len()
            } else {
                current.len()
            }
        } else {
            current.len()
        };
        if current.is_char_boundary(start) && current.is_char_boundary(end) {
            current.replace_range(start..end, "");
            search_from = start;
        } else {
            break;
        }
    }
    current
}

fn strip_event_handlers_and_js_uris(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut i = 0;

    while let Some(&b) = bytes.get(i) {
        if (b.is_ascii_whitespace() || b == b'/')
            && lower_bytes.get(i + 1) == Some(&b'o')
            && lower_bytes.get(i + 2) == Some(&b'n')
            && lower_bytes.get(i + 3).is_some_and(u8::is_ascii_alphabetic)
            && let Some(after_attr) = skip_event_attr(bytes, i + 1)
        {
            out.push(' ');
            i = after_attr;
            continue;
        }
        if lower_bytes
            .get(i..)
            .is_some_and(|s| s.starts_with(b"javascript:") || s.starts_with(b"vbscript:"))
        {
            out.push_str("#blocked:");
            i += if lower_bytes.get(i..).is_some_and(|s| s.starts_with(b"javascript:")) {
                "javascript:".len()
            } else {
                "vbscript:".len()
            };
            continue;
        }
        if lower_bytes
            .get(i..)
            .is_some_and(|s| s.starts_with(b"data:image/svg+xml") || s.starts_with(b"data:text/html"))
        {
            out.push_str("#blocked:");
            i += if lower_bytes.get(i..).is_some_and(|s| s.starts_with(b"data:image/svg+xml")) {
                "data:image/svg+xml".len()
            } else {
                "data:text/html".len()
            };
            continue;
        }
        let ch = input.get(i..).and_then(|s| s.chars().next()).unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn skip_event_attr(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    while bytes
        .get(j)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        j += 1;
    }
    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    if bytes.get(j).copied() != Some(b'=') {
        return None;
    }
    j += 1;
    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    let quote = bytes.get(j).copied()?;
    if quote == b'"' || quote == b'\'' {
        j += 1;
        while bytes.get(j).is_some_and(|&b| b != quote) {
            j += 1;
        }
        if j < bytes.len() {
            j += 1;
        }
        Some(j)
    } else {
        while bytes
            .get(j)
            .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
        {
            j += 1;
        }
        Some(j)
    }
}

fn collect_svg_ids(svg: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut search_from = 0;
    while let Some(slice) = svg.get(search_from..) {
        let Some(pos) = slice.find("id=") else {
            break;
        };
        let abs = search_from + pos + 3;
        let Some(rest) = svg.get(abs..) else {
            break;
        };
        let trimmed = rest.trim_start();
        if let Some(q) = trimmed.chars().next().filter(|c| matches!(c, '"' | '\''))
            && let Some(after_q) = trimmed.get(1..)
            && let Some(end) = after_q.find(q)
            && let Some(raw_val) = after_q.get(..end)
        {
            let val = raw_val.trim();
            if !val.is_empty()
                && val
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                ids.insert(val.to_string());
            }
            search_from = abs + (rest.len() - trimmed.len()) + 2 + end;
            continue;
        }
        search_from = abs;
    }
    ids
}

fn replace_id_references(svg: &str, old_id: &str, new_id: &str) -> String {
    let mut s = svg.to_string();
    for (pat, rep) in [
        (format!("id=\"{old_id}\""), format!("id=\"{new_id}\"")),
        (format!("id='{old_id}'"), format!("id='{new_id}'")),
        (format!("url(#{old_id})"), format!("url(#{new_id})")),
        (format!("href=\"#{old_id}\""), format!("href=\"#{new_id}\"")),
        (format!("href='#{old_id}'"), format!("href='#{new_id}'")),
    ] {
        s = s.replace(&pat, &rep);
    }
    s
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_svg_scripts_onclick_and_namespaces_defs() {
        let dirty = r#"<svg/onload="evil()" viewBox="0 0 10 10"><defs><linearGradient id="grad1"/></defs><scri<script></script>pt>bad()</script><scriptfoo/><script>alert(1)</script><rect onload="x()" fill="url(#grad1)"/><animate onbegin="x()"/></svg>"#;
        let clean = sanitize_and_namespace_svg(dirty).expect("clean svg");
        let lower = clean.svg.to_ascii_lowercase();
        assert!(!lower.contains("<script>"));
        assert!(!lower.contains("<script "));
        assert!(!lower.contains("<script/"));
        assert!(!lower.contains("alert(1)"));
        assert!(!lower.contains("bad()"));
        assert!(!lower.contains("onload"));
        assert!(!lower.contains("<animate"));
        assert!(clean.svg.contains(&clean.hash_prefix));
    }
}
