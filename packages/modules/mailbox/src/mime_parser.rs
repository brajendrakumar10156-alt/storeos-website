//! Zero-panic pure-Rust RFC-5322 / RFC-2047 / MIME parser, decode-before-strip XSS HTML sanitizer,
//! smart `Re:` subject deduplication, `In-Reply-To`/`References` threading, and auto-reply loop blocker.

pub use crate::mime_codecs::{decode_quoted_printable, decode_rfc2047_words, decode_transfer_encoding};
pub use crate::mime_sanitize::{sanitize_email_html_strict, strip_all_html_tags};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::EngineError;

const MAX_RAW_MIME_BYTES: usize = 2 * 1024 * 1024;
const MAX_MULTIPART_DEPTH: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedMimeEmail {
    pub from_email: String,
    pub to_email: String,
    pub subject: String,
    pub message_id_header: Option<String>,
    pub in_reply_to: Option<String>,
    pub references_ids: Vec<String>,
    pub is_auto_submitted: bool,
    pub text_body: String,
    pub html_sanitized: Option<String>,
    pub detected_order_ref: Option<String>,
    pub attachment_filenames: Vec<String>,
}

pub fn parse_rfc5322_mime(raw: &str) -> Result<ParsedMimeEmail, EngineError> {
    if raw.len() > MAX_RAW_MIME_BYTES {
        return Err(EngineError::Validation {
            code: "MIME_TOO_LARGE",
            message: "Inbound email exceeds 2 MiB MIME parsing ceiling".to_string(),
        });
    }
    let (head_block, body_block) = split_header_body(raw);
    let headers = parse_unfolded_headers(head_block);
    let find_hdr = |key: &str| -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
    };

    let from_email = extract_email_addr(&find_hdr("from").unwrap_or_default())
        .unwrap_or_else(|| "unknown@invalid.local".to_string());
    let to_email = extract_email_addr(&find_hdr("to").unwrap_or_default())
        .unwrap_or_else(|| "support@invalid.local".to_string());
    let raw_subj = find_hdr("subject").unwrap_or_else(|| "(No subject)".to_string());
    let subject = decode_rfc2047_words(&raw_subj).trim().to_string();
    let msg_id = find_hdr("message-id").and_then(|s| extract_bracketed_id(&s));
    let in_reply_to = find_hdr("in-reply-to").and_then(|s| extract_bracketed_id(&s));
    let references_ids = find_hdr("references")
        .map(|s| extract_all_bracketed_ids(&s))
        .unwrap_or_default();

    let is_auto = detect_auto_submitted(
        find_hdr("auto-submitted").as_deref(),
        find_hdr("precedence").as_deref(),
        find_hdr("x-auto-response-suppress").as_deref(),
    );

    let ctype = find_hdr("content-type").unwrap_or_else(|| "text/plain; charset=utf-8".to_string());
    let cte = find_hdr("content-transfer-encoding").unwrap_or_default();

    let mut plain_parts = Vec::new();
    let mut html_parts = Vec::new();
    let mut attachment_names = Vec::new();
    extract_mime_parts_recursive(
        &ctype,
        &cte,
        body_block,
        0,
        &mut plain_parts,
        &mut html_parts,
        &mut attachment_names,
    );

    let html_joined = if html_parts.is_empty() {
        None
    } else {
        Some(sanitize_email_html_strict(&html_parts.join("\n")))
    };
    let text_body = if !plain_parts.is_empty() {
        plain_parts.join("\n").trim().to_string()
    } else if let Some(h) = &html_joined {
        strip_all_html_tags(h)
    } else {
        String::new()
    };

    let detected_order_ref = extract_order_ref(&subject).or_else(|| extract_order_ref(&text_body));
    Ok(ParsedMimeEmail {
        from_email,
        to_email,
        subject: if subject.is_empty() {
            "(No subject)".to_string()
        } else {
            subject
        },
        message_id_header: msg_id,
        in_reply_to,
        references_ids,
        is_auto_submitted: is_auto,
        text_body,
        html_sanitized: html_joined,
        detected_order_ref,
        attachment_filenames: attachment_names,
    })
}

pub fn detect_auto_submitted(
    auto_sub: Option<&str>,
    precedence: Option<&str>,
    x_suppress: Option<&str>,
) -> bool {
    if let Some(v) = auto_sub {
        let low = v.trim().to_ascii_lowercase();
        if !low.is_empty() && low != "no" {
            return true;
        }
    }
    if let Some(p) = precedence
        && matches!(
            p.trim().to_ascii_lowercase().as_str(),
            "bulk" | "junk" | "list" | "auto_reply"
        )
    {
        return true;
    }
    x_suppress
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

pub fn normalize_subject_for_thread(raw: &str) -> String {
    let mut cur = raw.trim();
    for _ in 0..8 {
        let low = cur.to_ascii_lowercase();
        let rest_opt = if low.starts_with("re:") {
            cur.get(3..)
        } else if low.starts_with("fwd:") {
            cur.get(4..)
        } else if low.starts_with("fw:") || low.starts_with("aw:") {
            cur.get(3..)
        } else {
            None
        };
        if let Some(rest) = rest_opt {
            cur = rest.trim_start();
        } else {
            break;
        }
    }
    cur.to_ascii_lowercase()
}

pub fn format_reply_subject(raw_subject: &str) -> String {
    let clean = raw_subject.trim();
    if clean.to_ascii_lowercase().starts_with("re:") {
        clean.to_string()
    } else if clean.is_empty() {
        "Re: Support Request".to_string()
    } else {
        format!("Re: {clean}")
    }
}

pub fn compute_thread_key(
    from_email: &str,
    subject: &str,
    in_reply_to: Option<&str>,
    references: &[String],
) -> (String, Option<String>) {
    if let Some(root) = references.first().map(String::as_str).or(in_reply_to) {
        let norm_root = root.trim().to_ascii_lowercase();
        if !norm_root.is_empty() {
            return (format!("rfc:{norm_root}"), Some(norm_root));
        }
    }
    let norm_subj = normalize_subject_for_thread(subject);
    let key = format!("subj:{}:{norm_subj}", from_email.trim().to_ascii_lowercase());
    (key, None)
}

pub fn make_snippet_160(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

pub fn extract_order_ref(input: &str) -> Option<String> {
    let lower = input.to_ascii_lowercase();
    for marker in ['#', '@'] {
        for (idx, _) in lower.match_indices(marker) {
            if let Some(tail) = input.get(idx + marker.len_utf8()..) {
                let token: String = tail
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                if token.len() >= 4 && token.chars().any(|c| c.is_ascii_digit()) {
                    return Some(token);
                }
            }
        }
    }
    None
}

fn split_header_body(raw: &str) -> (&str, &str) {
    if let Some((h, b)) = raw.split_once("\r\n\r\n") {
        return (h, b);
    }
    if let Some((h, b)) = raw.split_once("\n\n") {
        return (h, b);
    }
    (raw, "")
}

fn parse_unfolded_headers(head: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in head.lines() {
        let clean = line.trim_end_matches('\r');
        if clean.starts_with(' ') || clean.starts_with('\t') {
            if let Some((_, last_val)) = out.last_mut() {
                last_val.push(' ');
                last_val.push_str(clean.trim());
            }
            continue;
        }
        if let Some((name, val)) = clean.split_once(':') {
            out.push((name.trim().to_string(), val.trim().to_string()));
        }
    }
    out
}

fn extract_mime_parts_recursive(
    content_type: &str,
    transfer_encoding: &str,
    body: &str,
    depth: usize,
    plain_parts: &mut Vec<String>,
    html_parts: &mut Vec<String>,
    attachment_names: &mut Vec<String>,
) {
    if depth >= MAX_MULTIPART_DEPTH {
        return;
    }
    let low_ct = content_type.to_ascii_lowercase();
    if low_ct.contains("multipart/")
        && let Some(boundary) = extract_param_value(content_type, "boundary")
        && !boundary.is_empty()
    {
        let marker = format!("--{boundary}");
        for chunk in body.split(&marker).skip(1) {
            let trimmed_chunk = chunk.trim_start_matches(['\r', '\n']);
            if trimmed_chunk.starts_with("--") || trimmed_chunk.is_empty() {
                continue;
            }
            let (p_head, p_body) = split_header_body(trimmed_chunk);
            let hdrs = parse_unfolded_headers(p_head);
            let get_h = |k: &str| -> String {
                hdrs.iter()
                    .find(|(hk, _)| hk.eq_ignore_ascii_case(k))
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            };
            let sub_ct = {
                let s = get_h("content-type");
                if s.is_empty() { "text/plain".to_string() } else { s }
            };
            let sub_cte = get_h("content-transfer-encoding");
            let disp = get_h("content-disposition");
            if let Some(fname) = extract_param_value(&disp, "filename")
                .or_else(|| extract_param_value(&sub_ct, "name"))
            {
                attachment_names.push(decode_rfc2047_words(&fname));
                if disp.to_ascii_lowercase().starts_with("attachment") {
                    continue;
                }
            }
            extract_mime_parts_recursive(
                &sub_ct,
                &sub_cte,
                p_body.trim_end(),
                depth + 1,
                plain_parts,
                html_parts,
                attachment_names,
            );
        }
        return;
    }

    let decoded = decode_transfer_encoding(transfer_encoding, body);
    if low_ct.contains("text/html") {
        html_parts.push(decoded);
    } else if low_ct.contains("text/plain") || low_ct.trim().is_empty() {
        plain_parts.push(decoded);
    }
}

fn extract_param_value(header_val: &str, key: &str) -> Option<String> {
    let target = format!("{}=", key.to_ascii_lowercase());
    for part in header_val.split(';') {
        let t = part.trim();
        let low = t.to_ascii_lowercase();
        if low.starts_with(&target) {
            let val = t.get(target.len()..).unwrap_or("").trim();
            return Some(val.trim_matches('"').to_string());
        }
    }
    None
}

fn extract_email_addr(raw: &str) -> Option<String> {
    if let (Some(l), Some(r)) = (raw.rfind('<'), raw.rfind('>'))
        && l < r
        && let Some(inner) = raw.get(l + 1..r)
    {
        return Some(inner.trim().to_ascii_lowercase());
    }
    let clean = raw.trim().to_ascii_lowercase();
    if clean.contains('@') && !clean.contains(' ') {
        Some(clean)
    } else {
        None
    }
}

fn extract_bracketed_id(raw: &str) -> Option<String> {
    let l = raw.find('<')?;
    let r = raw.get(l + 1..)?.find('>')?;
    let inner = raw.get(l + 1..l + 1 + r)?.trim();
    (!inner.is_empty()).then(|| inner.to_string())
}

fn extract_all_bracketed_ids(raw: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut cur = raw;
    while let Some(l) = cur.find('<') {
        let after = cur.get(l + 1..).unwrap_or("");
        if let Some(r) = after.find('>') {
            let id = after.get(..r).unwrap_or("").trim();
            if !id.is_empty() {
                ids.push(id.to_string());
            }
            cur = after.get(r + 1..).unwrap_or("");
        } else {
            break;
        }
    }
    ids
}
