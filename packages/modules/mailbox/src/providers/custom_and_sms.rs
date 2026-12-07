//! Pure-Rust dispatch adapters for Indian SMS gateways (Fast2SMS, Twilio)
//! and Universal Custom HTTPS API Bridges (Apps Script Web App, WATI, Interakt, Gupshup, Webhook).

use crate::models::NotificationProviderKind;
use crate::providers::traits::{require_non_empty_secret, DispatchEnvelope, PreparedHttpDispatch};
use crate::templates::json_map_to_jinja;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use minijinja::{context, Environment, Value as JinjaValue};
use serde_json::{json, Map, Value};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::sanitize::{
    validate_e164_phone_basic, validate_public_https_url, validate_safe_outbound_header_name,
};
use storeos_kernel::types::EngineError;

fn extract_indian_10_digit_mobile(raw: &str) -> Result<String, EngineError> {
    let e164 = validate_e164_phone_basic(raw)?;
    let Some(local) = e164.strip_prefix("+91") else {
        return Err(EngineError::Validation {
            code: "INVALID_INDIAN_MOBILE",
            message: "Fast2SMS requires a valid +91 or 10-digit Indian mobile number".into(),
        });
    };
    if local.len() == 10
        && matches!(local.as_bytes().first().copied(), Some(b'6'..=b'9'))
        && local.bytes().all(|b| b.is_ascii_digit())
    {
        Ok(local.to_string())
    } else {
        Err(EngineError::Validation {
            code: "INVALID_INDIAN_MOBILE",
            message: "Indian mobile local number must be 10 digits starting with 6..9".into(),
        })
    }
}

fn collect_dlt_var_values(variables: &Map<String, Value>) -> String {
    let mut indexed: Vec<(usize, String)> = Vec::new();
    for (k, v) in variables {
        if let Some(num_str) = k.strip_prefix("var")
            && let Ok(idx) = num_str.parse::<usize>()
        {
            let s = match v {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            indexed.push((idx, s));
        }
    }
    indexed.sort_by_key(|(idx, _)| *idx);
    if !indexed.is_empty() {
        return indexed
            .into_iter()
            .map(|(_, s)| s)
            .collect::<Vec<_>>()
            .join("|");
    }
    match variables
        .get("otp_code")
        .or_else(|| variables.get("variables_values"))
    {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn validate_safe_header_pair(
    name: &str,
    value: &str,
) -> Result<(String, String), EngineError> {
    let clean_name = validate_safe_outbound_header_name(name)?;
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) || value.len() > 2048 {
        return Err(EngineError::Validation {
            code: "INVALID_CUSTOM_HEADER_VALUE",
            message: "Outbound header value contains control characters or exceeds 2048 bytes"
                .into(),
        });
    }
    Ok((clean_name, value.trim().to_string()))
}

pub(crate) fn collect_safe_email_headers(
    env: &DispatchEnvelope,
) -> Result<Map<String, Value>, EngineError> {
    let mut hdrs = Map::new();
    if let Some(irt) = env.in_reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
        let (_, v) = validate_safe_header_pair("In-Reply-To", irt)?;
        hdrs.insert("In-Reply-To".to_string(), Value::String(v));
    }
    if let Some(refs) = env
        .references_header
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let (_, v) = validate_safe_header_pair("References", refs)?;
        hdrs.insert("References".to_string(), Value::String(v));
    }
    for (raw_k, raw_v) in &env.extra_headers {
        let (k, v) = validate_safe_header_pair(raw_k, raw_v)?;
        hdrs.insert(k, Value::String(v));
    }
    Ok(hdrs)
}

fn escape_json_str_inner(raw: &str) -> Result<String, EngineError> {
    let quoted =
        serde_json::to_string(raw).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let trimmed = quoted
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(&quoted);
    Ok(trimmed.to_string())
}

fn escape_json_value_for_template(val: &Value) -> Result<Value, EngineError> {
    match val {
        Value::String(s) => Ok(Value::String(escape_json_str_inner(s)?)),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(escape_json_value_for_template(item)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone(), escape_json_value_for_template(v)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

pub fn prepare_fast2sms_dispatch(
    api_key: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = require_non_empty_secret(api_key, "Fast2SMS")?;
    let mobile10 = extract_indian_10_digit_mobile(&env.to_recipient)?;
    let var_values = collect_dlt_var_values(&env.variables);

    let body = if let Some(dlt) = env.dlt_meta.as_ref() {
        json!({
            "route": "dlt",
            "sender_id": dlt.sender_id,
            "message": dlt.dlt_template_id,
            "entity_id": dlt.pe_id,
            "variables_values": var_values,
            "flash": 0,
            "numbers": mobile10,
        })
    } else if env.variables.contains_key("otp_code")
        || env.template_key.to_ascii_lowercase().contains("otp")
    {
        json!({
            "route": "otp",
            "variables_values": var_values,
            "flash": 0,
            "numbers": mobile10,
        })
    } else {
        json!({
            "route": "q",
            "message": env.text_body,
            "language": "english",
            "flash": 0,
            "numbers": mobile10,
        })
    };

    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::Fast2Sms,
        method: "POST".to_string(),
        url: "https://www.fast2sms.com/dev/bulkV2".to_string(),
        headers: vec![
            ("authorization".to_string(), key.to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json: body,
    })
}

pub fn prepare_twilio_sms_dispatch(
    account_colon_token: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let (sid_raw, tok_raw) = account_colon_token
        .trim()
        .split_once(':')
        .ok_or(EngineError::Validation {
            code: "INVALID_TWILIO_SECRET",
            message: "Twilio secret must be formatted as '<account_sid>:<auth_token>'".into(),
        })?;
    let sid = sid_raw.trim();
    let tok = tok_raw.trim();
    if !sid.starts_with("AC")
        || !(6..=64).contains(&sid.len())
        || tok.is_empty()
        || !sid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(EngineError::Validation {
            code: "INVALID_TWILIO_SECRET",
            message: "Twilio Account SID must start with 'AC' and include a non-empty auth token"
                .into(),
        });
    }
    let to_e164 = validate_e164_phone_basic(&env.to_recipient)?;
    let raw_sender = env
        .region_or_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(EngineError::Validation {
            code: "TWILIO_SENDER_REQUIRED",
            message: "Twilio From E.164 phone or MessagingServiceSid ('MG...') is required in region_or_endpoint".into(),
        })?;

    let mut body = Map::new();
    body.insert("To".into(), json!(to_e164));
    body.insert("Body".into(), json!(env.text_body));
    if raw_sender.starts_with("MG") {
        if !(6..=64).contains(&raw_sender.len())
            || !raw_sender.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(EngineError::Validation {
                code: "INVALID_TWILIO_SENDER",
                message: "Twilio MessagingServiceSid must be 'MG' followed by alphanumeric characters".into(),
            });
        }
        body.insert("MessagingServiceSid".into(), json!(raw_sender));
    } else {
        let from_e164 = validate_e164_phone_basic(raw_sender)?;
        body.insert("From".into(), json!(from_e164));
    }

    let basic = STANDARD.encode(format!("{sid}:{tok}").as_bytes());
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::TwilioSms,
        method: "POST".to_string(),
        url: format!("https://api.twilio.com/2010-04-01/Accounts/{sid}/Messages.json"),
        headers: vec![
            ("Authorization".to_string(), format!("Basic {basic}")),
            (
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        body_json: Value::Object(body),
    })
}

pub fn prepare_custom_bridge_dispatch(
    kind: NotificationProviderKind,
    secret_plain: &str,
    env: &DispatchEnvelope,
    now_ms: i64,
) -> Result<PreparedHttpDispatch, EngineError> {
    let spec = env.custom_bridge.as_ref().ok_or(EngineError::Validation {
        code: "CUSTOM_BRIDGE_SPEC_REQUIRED",
        message: "CustomChannelBridge configuration spec missing".into(),
    })?;
    let safe_url = validate_public_https_url(&spec.endpoint_url)?;
    let trimmed_secret = require_non_empty_secret(secret_plain, "Custom bridge")?;
    let channel_label = match kind {
        NotificationProviderKind::CustomEmailBridge => "EMAIL",
        NotificationProviderKind::CustomSmsBridge => "SMS",
        NotificationProviderKind::CustomWhatsappBridge => "WHATSAPP",
        _ => "WEBHOOK",
    };

    let mut payload_val = if let Some(tpl) = spec
        .payload_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut mj = Environment::new();
        mj.set_recursion_limit(64);
        mj.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
        mj.add_template("bridge_body", tpl)
            .map_err(|err| EngineError::Validation {
                code: "INVALID_BRIDGE_TEMPLATE",
                message: format!("Malformed bridge Jinja template: {err}"),
            })?;
        let escaped_vars = match escape_json_value_for_template(&Value::Object(env.variables.clone()))? {
            Value::Object(m) => json_map_to_jinja(&m),
            _ => JinjaValue::from(()),
        };
        let rendered = mj
            .get_template("bridge_body")
            .map_err(|err| EngineError::Permanent(err.to_string()))?
            .render(context! {
                to => escape_json_str_inner(&env.to_recipient)?,
                subject => escape_json_str_inner(&env.subject)?,
                html => escape_json_str_inner(&env.html_body)?,
                text => escape_json_str_inner(&env.text_body)?,
                from_email => escape_json_str_inner(&env.from_email)?,
                from_name => env.from_name.as_deref().map(escape_json_str_inner).transpose()?,
                reply_to => env.reply_to.as_deref().map(escape_json_str_inner).transpose()?,
                template_key => escape_json_str_inner(&env.template_key)?,
                channel => channel_label,
                idempotency_key => escape_json_str_inner(&env.idempotency_key)?,
                variables => escaped_vars,
            })
            .map_err(|err| EngineError::Validation {
                code: "BRIDGE_TEMPLATE_RENDER_ERROR",
                message: format!("Failed to render bridge template: {err}"),
            })?;
        serde_json::from_str::<Value>(&rendered).map_err(|err| EngineError::Validation {
            code: "INVALID_BRIDGE_TEMPLATE_JSON",
            message: format!("Rendered custom bridge payload must be valid JSON: {err}"),
        })?
    } else {
        json!({
            "channel": channel_label,
            "idempotency_key": env.idempotency_key,
            "to": env.to_recipient,
            "from_email": env.from_email,
            "from_name": env.from_name,
            "reply_to": env.reply_to,
            "subject": env.subject,
            "html": env.html_body,
            "text": env.text_body,
            "template_key": env.template_key,
            "variables": env.variables,
            "dlt_meta": env.dlt_meta,
            "wa_template": env.wa_template,
        })
    };

    if let Some(field) = spec
        .body_auth_token_field
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if field.len() > 64 || field.bytes().any(|b| b.is_ascii_control()) {
            return Err(EngineError::Validation {
                code: "INVALID_BODY_AUTH_FIELD",
                message: "body_auth_token_field contains invalid characters".into(),
            });
        }
        let obj = payload_val
            .as_object_mut()
            .ok_or(EngineError::Validation {
                code: "CUSTOM_BRIDGE_OBJECT_REQUIRED",
                message: "Custom bridge payload must be a JSON object when body_auth_token_field is set".into(),
            })?;
        obj.insert(field.to_string(), Value::String(trimmed_secret.to_string()));
    }

    let canonical_json =
        serde_json::to_string(&payload_val).map_err(|err| EngineError::Permanent(err.to_string()))?;

    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        (
            "X-StoreOS-Idempotency-Key".to_string(),
            env.idempotency_key.clone(),
        ),
    ];

    if let Some(auth_hdr) = spec
        .auth_header_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let auth_val = if auth_hdr.eq_ignore_ascii_case("authorization") {
            format!("Bearer {trimmed_secret}")
        } else {
            trimmed_secret.to_string()
        };
        headers.push(validate_safe_header_pair(auth_hdr, &auth_val)?);
    }

    if let Some(hmac_hdr) = spec
        .hmac_header_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let signing_input = format!("{now_ms}.{canonical_json}");
        let sig_hex =
            compute_hmac_sha256_hex(trimmed_secret.as_bytes(), signing_input.as_bytes())?;
        headers.push(validate_safe_header_pair(
            hmac_hdr,
            &format!("t={now_ms},v1={sig_hex}"),
        )?);
    }

    for (raw_name, raw_val) in &spec.custom_headers {
        headers.push(validate_safe_header_pair(raw_name, raw_val)?);
    }

    Ok(PreparedHttpDispatch {
        provider: kind,
        method: "POST".to_string(),
        url: safe_url,
        headers,
        body_json: payload_val,
    })
}
