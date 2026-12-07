//! Pure-Rust GSM-7 (`160/153`) vs UCS-2 (`70/67`) SMS Segmenter, India TRAI DLT `{#var#}` Validator,
//! and Grapheme-Cluster Safe Truncator (`unicode-segmentation`).

use crate::models_ops::SmsEncoding;
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmsSegmentAnalysis {
    pub encoding: SmsEncoding,
    pub code_units: usize,
    pub segments: usize,
    pub max_single_segment: usize,
    pub max_concat_segment: usize,
}

const fn is_gsm7_basic(ch: char) -> bool {
    matches!(
        ch,
        '@' | '£' | '$' | '¥' | 'è' | 'é' | 'ù' | 'ì' | 'ò' | 'Ç' | '\n' | 'Ø' | 'ø' | '\r'
            | 'Å' | 'å' | 'Δ' | '_' | 'Φ' | 'Γ' | 'Λ' | 'Ω' | 'Π' | 'Ψ' | 'Σ' | 'Θ' | 'Ξ'
            | 'Æ' | 'æ' | 'ß' | 'É' | ' ' | '!' | '"' | '#' | '¤' | '%' | '&' | '\'' | '('
            | ')' | '*' | '+' | ',' | '-' | '.' | '/' | '0'..='9' | ':' | ';' | '<' | '='
            | '>' | '?' | '¡' | 'A'..='Z' | 'Ä' | 'Ö' | 'Ñ' | 'Ü' | '§' | '¿' | 'a'..='z'
            | 'ä' | 'ö' | 'ñ' | 'ü' | 'à'
    )
}

const fn is_gsm7_extended(ch: char) -> bool {
    matches!(ch, '\u{000C}' | '^' | '{' | '}' | '\\' | '[' | '~' | ']' | '|' | '€')
}

pub fn analyze_sms_segments(text: &str) -> SmsSegmentAnalysis {
    let mut gsm7_ok = true;
    let mut gsm7_septets: usize = 0;
    let mut utf16_units: usize = 0;

    for ch in text.chars() {
        utf16_units = utf16_units.saturating_add(ch.len_utf16());
        if !gsm7_ok {
            continue;
        }
        if is_gsm7_basic(ch) {
            gsm7_septets = gsm7_septets.saturating_add(1);
        } else if is_gsm7_extended(ch) {
            gsm7_septets = gsm7_septets.saturating_add(2);
        } else {
            gsm7_ok = false;
        }
    }

    if gsm7_ok {
        let segments = if gsm7_septets == 0 {
            0
        } else if gsm7_septets <= 160 {
            1
        } else {
            gsm7_septets.div_ceil(153)
        };
        SmsSegmentAnalysis {
            encoding: SmsEncoding::Gsm7,
            code_units: gsm7_septets,
            segments,
            max_single_segment: 160,
            max_concat_segment: 153,
        }
    } else {
        let segments = if utf16_units == 0 {
            0
        } else if utf16_units <= 70 {
            1
        } else {
            utf16_units.div_ceil(67)
        };
        SmsSegmentAnalysis {
            encoding: SmsEncoding::Ucs2,
            code_units: utf16_units,
            segments,
            max_single_segment: 70,
            max_concat_segment: 67,
        }
    }
}

pub fn truncate_graphemes_safe(text: &str, max_graphemes: usize) -> String {
    text.graphemes(true).take(max_graphemes).collect()
}

/// Validates India TRAI DLT compliance: PE ID digits, 6-char sender header, static copy around `{#var#}`,
/// and strict `<= 30` char limit per dynamic `{#var#}` substitution value.
pub fn validate_dlt_template_vars(
    body_template: &str,
    pe_id: Option<&str>,
    sender_id: Option<&str>,
    variables: &Map<String, Value>,
) -> Result<(), EngineError> {
    let body = body_template.trim();
    if body.is_empty() || body.len() > 1500 {
        return Err(EngineError::Validation {
            code: "INVALID_DLT_BODY",
            message: "DLT template body must be 1..=1500 characters".into(),
        });
    }
    if let Some(pe) = pe_id.map(str::trim).filter(|s| !s.is_empty())
        && (!(10..=30).contains(&pe.len()) || !pe.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(EngineError::Validation {
            code: "INVALID_DLT_PE_ID",
            message: "India DLT Principal Entity ID must be 10..=30 ASCII digits".into(),
        });
    }
    if let Some(sid) = sender_id.map(str::trim).filter(|s| !s.is_empty())
        && (!(3..=11).contains(&sid.len())
            || !sid.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err(EngineError::Validation {
            code: "INVALID_DLT_SENDER_ID",
            message: "DLT sender header must be 3..=11 ASCII alphanumeric characters".into(),
        });
    }

    let static_only = body.replace("{#var#}", "");
    if static_only.trim().chars().count() < 4 {
        return Err(EngineError::Validation {
            code: "DLT_STATIC_CONTENT_TOO_SHORT",
            message: "TRAI DLT templates must contain meaningful static text besides {#var#}"
                .into(),
        });
    }

    for (k, v) in variables {
        if !(k.starts_with("var") || k == "otp_code") {
            continue;
        }
        let num_str: String;
        let str_val = match v {
            Value::String(s) => s.as_str(),
            Value::Number(n) => {
                num_str = n.to_string();
                num_str.as_str()
            }
            Value::Bool(_) => continue,
            _ => {
                return Err(EngineError::Validation {
                    code: "INVALID_DLT_VAR_TYPE",
                    message: format!("DLT variable '{k}' must be scalar text or number"),
                });
            }
        };
        let char_len = str_val.chars().count();
        if char_len > 30 {
            return Err(EngineError::Validation {
                code: "DLT_VAR_EXCEEDS_30_CHARS",
                message: format!(
                    "TRAI DLT restricts '{{#var#}}' ('{k}') to <= 30 characters (got {char_len})"
                ),
            });
        }
    }
    Ok(())
}
