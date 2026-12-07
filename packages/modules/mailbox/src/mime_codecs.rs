//! RFC-2047 header word decoder (`=?utf-8?B?...?=` / `=?utf-8?Q?...?=`),
//! Quoted-Printable decoder, and Base64 transfer-encoding decoder (zero slice indexing).

use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};

pub fn decode_transfer_encoding(encoding: &str, raw_body: &str) -> String {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => {
            let compact: String = raw_body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            B64_STD
                .decode(compact.as_bytes())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_else(|_| raw_body.to_string())
        }
        "quoted-printable" => decode_quoted_printable(raw_body),
        _ => raw_body.to_string(),
    }
}

pub fn decode_quoted_printable(raw: &str) -> String {
    let mut out_bytes: Vec<u8> = Vec::with_capacity(raw.len());
    let mut bytes = raw.as_bytes().iter().copied().peekable();
    while let Some(b) = bytes.next() {
        if b == b'=' {
            match bytes.peek().copied() {
                Some(b'\r') => {
                    let _ = bytes.next();
                    if bytes.peek().copied() == Some(b'\n') {
                        let _ = bytes.next();
                    }
                    continue;
                }
                Some(b'\n') => {
                    let _ = bytes.next();
                    continue;
                }
                Some(h1) => {
                    let mut clone = bytes.clone();
                    let _ = clone.next();
                    if let Some(h2) = clone.peek().copied()
                        && let (Some(n1), Some(n2)) = (hex_val(h1), hex_val(h2))
                    {
                        let _ = bytes.next();
                        let _ = bytes.next();
                        out_bytes.push((n1 << 4) | n2);
                        continue;
                    }
                }
                None => {}
            }
        }
        out_bytes.push(b);
    }
    String::from_utf8_lossy(&out_bytes).into_owned()
}

pub fn decode_rfc2047_words(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find("=?") {
        if let Some(prefix) = rest.get(..start) {
            out.push_str(prefix);
        }
        let after = rest.get(start + 2..).unwrap_or("");
        if let Some(q1) = after.find('?')
            && let Some(after_cs) = after.get(q1 + 1..)
            && let Some(q2) = after_cs.find('?')
            && let Some(after_enc) = after_cs.get(q2 + 1..)
            && let Some(end) = after_enc.find("?=")
        {
            let enc = after_cs.get(..q2).unwrap_or("");
            let payload = after_enc.get(..end).unwrap_or("");
            if enc.eq_ignore_ascii_case("B")
                && let Ok(bytes) = B64_STD.decode(payload.as_bytes())
            {
                out.push_str(&String::from_utf8_lossy(&bytes));
                rest = after_enc.get(end + 2..).unwrap_or("");
                continue;
            } else if enc.eq_ignore_ascii_case("Q") {
                let qp_in = payload.replace('_', " ");
                out.push_str(&decode_quoted_printable(&qp_in));
                rest = after_enc.get(end + 2..).unwrap_or("");
                continue;
            }
        }
        out.push_str("=?");
        rest = after;
    }
    out.push_str(rest);
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
