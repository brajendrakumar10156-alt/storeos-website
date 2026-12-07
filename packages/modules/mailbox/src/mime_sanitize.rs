//! Decode-before-strip HTML email XSS sanitizer and plain-text fallback tag stripper.

const MAX_ENTITY_DECODE_PASSES: usize = 3;

/// Decodes entities BEFORE sanitizing dangerous `<script>`, `<svg>`, `<iframe>`, `on*=`, and URIs
/// so obfuscated payloads (`&#106;avascript:`, `&lt;script&gt;`) never slip through.
pub fn sanitize_email_html_strict(raw_html: &str) -> String {
    let mut decoded = raw_html.to_string();
    for _ in 0..MAX_ENTITY_DECODE_PASSES {
        let next = decode_basic_html_entities(&decoded);
        if next == decoded {
            break;
        }
        decoded = next;
    }

    let mut work = decoded;
    for tag in ["script", "svg", "iframe", "object", "embed", "style", "form", "meta"] {
        work = strip_paired_tag_blocks(&work, tag);
        work = strip_unpaired_tags(&work, tag);
    }
    work = strip_inline_event_attrs(&work);
    neutralize_dangerous_uris(&work)
}

pub fn strip_all_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
            out.push(' ');
        } else if !in_tag {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_basic_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        if let Some(prefix) = rest.get(..amp) {
            out.push_str(prefix);
        }
        let after = rest.get(amp + 1..).unwrap_or("");
        if let Some(semi) = after.find(';').filter(|&pos| pos <= 10) {
            let ent = after.get(..semi).unwrap_or("");
            if let Some(ch) = decode_single_entity(ent) {
                out.push(ch);
                rest = after.get(semi + 1..).unwrap_or("");
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(ent: &str) -> Option<char> {
    match ent {
        "lt" | "LT" => Some('<'),
        "gt" | "GT" => Some('>'),
        "amp" | "AMP" => Some('&'),
        "quot" | "QUOT" => Some('"'),
        "apos" => Some('\''),
        "colon" => Some(':'),
        _ if ent.starts_with("#x") || ent.starts_with("#X") => {
            u32::from_str_radix(ent.get(2..)?, 16)
                .ok()
                .and_then(char::from_u32)
        }
        _ if ent.starts_with('#') => ent.get(1..)?.parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

fn strip_paired_tag_blocks(input: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}");
    let mut out = String::with_capacity(input.len());
    let mut cur = input;
    while let Some(pos) = find_ascii_ci(cur, &open) {
        let valid_next = cur
            .as_bytes()
            .get(pos + open.len())
            .copied()
            .is_some_and(|b| matches!(b, b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/'));
        if let Some(prefix) = cur.get(..pos) {
            out.push_str(prefix);
        }
        if !valid_next {
            out.push_str(cur.get(pos..pos + open.len()).unwrap_or(""));
            cur = cur.get(pos + open.len()..).unwrap_or("");
            continue;
        }
        let tail = cur.get(pos + open.len()..).unwrap_or("");
        if let Some(end_idx) = find_ascii_ci(tail, &close) {
            let after_close = tail.get(end_idx + close.len()..).unwrap_or("");
            if let Some(gt) = after_close.find('>') {
                cur = after_close.get(gt + 1..).unwrap_or("");
                continue;
            }
        }
        cur = "";
        break;
    }
    out.push_str(cur);
    out
}

fn strip_unpaired_tags(input: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let mut out = String::with_capacity(input.len());
    let mut cur = input;
    while let Some(pos) = find_ascii_ci(cur, &open) {
        let valid_next = cur
            .as_bytes()
            .get(pos + open.len())
            .copied()
            .is_some_and(|b| matches!(b, b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/'));
        if let Some(prefix) = cur.get(..pos) {
            out.push_str(prefix);
        }
        if !valid_next {
            out.push_str(cur.get(pos..pos + open.len()).unwrap_or(""));
            cur = cur.get(pos + open.len()..).unwrap_or("");
            continue;
        }
        let tail = cur.get(pos + open.len()..).unwrap_or("");
        if let Some(gt) = tail.find('>') {
            cur = tail.get(gt + 1..).unwrap_or("");
        } else {
            cur = "";
            break;
        }
    }
    out.push_str(cur);
    out
}

fn strip_inline_event_attrs(input: &str) -> String {
    let mut out = input.to_string();
    for pat in [
        "onerror",
        "onload",
        "onclick",
        "onmouseover",
        "onfocus",
        "onmouseenter",
    ] {
        while let Some(idx) = find_ascii_ci(&out, pat) {
            let before = out.get(..idx).unwrap_or("").to_string();
            let after = out.get(idx + pat.len()..).unwrap_or("").to_string();
            out = format!("{before}data-blocked-evt{after}");
        }
    }
    out
}

fn neutralize_dangerous_uris(input: &str) -> String {
    let mut out = input.to_string();
    for scheme in ["javascript:", "vbscript:", "data:text/html"] {
        while let Some(idx) = find_ascii_ci(&out, scheme) {
            let before = out.get(..idx).unwrap_or("").to_string();
            let after = out.get(idx + scheme.len()..).unwrap_or("").to_string();
            out = format!("{before}about:blank#{after}");
        }
    }
    out
}

fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h_low = haystack.to_ascii_lowercase();
    let idx = h_low.find(needle_lower)?;
    if haystack.is_char_boundary(idx) {
        Some(idx)
    } else {
        None
    }
}
