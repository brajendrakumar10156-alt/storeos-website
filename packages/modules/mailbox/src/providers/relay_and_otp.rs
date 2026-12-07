//! Secondary Email, Forwarding, Meta WhatsApp, India DLT SMS (`MSG91`), and LocalStub Adapters:
//! `Brevo`, `SendGrid`, `KumoMTA` (SSRF-verified URL), `CloudflareEmailRouting`, `MetaWhatsapp`, `Msg91Sms`.

use crate::models::NotificationProviderKind;
use crate::providers::traits::{
    require_non_empty_secret as non_empty_key, DispatchEnvelope, PreparedHttpDispatch,
};
use serde_json::json;
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::EngineError;

pub fn prepare_brevo_dispatch(
    api_key: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = non_empty_key(api_key, "Brevo")?;
    let hdrs = crate::providers::custom_and_sms::collect_safe_email_headers(env)?;
    let mut body = json!({
        "sender": {
            "email": env.from_email.trim(),
            "name": env.from_name.as_deref().unwrap_or("StoreOS")
        },
        "to": [{ "email": env.to_recipient.trim() }],
        "subject": env.subject.trim(),
        "htmlContent": env.html_body,
        "textContent": env.text_body,
    });
    if let Some(obj) = body.as_object_mut() {
        if let Some(rt) = env.reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
            obj.insert("replyTo".into(), json!({ "email": rt.trim() }));
        }
        if !hdrs.is_empty() {
            obj.insert("headers".into(), serde_json::Value::Object(hdrs));
        }
        if !env.inline_attachments.is_empty() {
            let atts: Vec<serde_json::Value> = env
                .inline_attachments
                .iter()
                .map(|a| json!({ "name": a.file_name, "content": a.content_base64 }))
                .collect();
            obj.insert("attachment".into(), serde_json::Value::Array(atts));
        }
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::Brevo,
        method: "POST".to_string(),
        url: "https://api.brevo.com/v3/smtp/email".to_string(),
        headers: vec![
            ("api-key".to_string(), key.to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json: body,
    })
}

pub fn prepare_sendgrid_dispatch(
    api_key: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = non_empty_key(api_key, "SendGrid")?;
    let hdrs = crate::providers::custom_and_sms::collect_safe_email_headers(env)?;
    let mut body = json!({
        "personalizations": [{ "to": [{ "email": env.to_recipient.trim() }] }],
        "from": { "email": env.from_email.trim() },
        "subject": env.subject.trim(),
        "content": [
            { "type": "text/plain", "value": env.text_body },
            { "type": "text/html", "value": env.html_body }
        ]
    });
    if let Some(obj) = body.as_object_mut() {
        if let Some(rt) = env.reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
            obj.insert("reply_to".into(), json!({ "email": rt.trim() }));
        }
        if !hdrs.is_empty() {
            obj.insert("headers".into(), serde_json::Value::Object(hdrs));
        }
        if !env.inline_attachments.is_empty() {
            let atts: Vec<serde_json::Value> = env
                .inline_attachments
                .iter()
                .map(|a| json!({
                    "filename": a.file_name,
                    "type": a.content_type,
                    "content": a.content_base64,
                    "disposition": "attachment"
                }))
                .collect();
            obj.insert("attachments".into(), serde_json::Value::Array(atts));
        }
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::SendGrid,
        method: "POST".to_string(),
        url: "https://api.sendgrid.com/v3/mail/send".to_string(),
        headers: vec![
            ("Authorization".to_string(), format!("Bearer {key}")),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json: body,
    })
}

pub fn prepare_kumomta_dispatch(
    api_key: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let raw_url = env.region_or_endpoint.as_deref().ok_or_else(|| EngineError::Validation {
        code: "MISSING_KUMOMTA_URL",
        message: "KumoMTA requires a validated public HTTPS relay URL".to_string(),
    })?;
    let safe_base = validate_public_https_url(raw_url)?;
    let url = if safe_base.trim_end_matches('/').ends_with("/inject/v1") {
        safe_base
    } else {
        format!("{}/api/inject/v1", safe_base.trim_end_matches('/'))
    };
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    let key = api_key.trim();
    if !key.is_empty() {
        headers.push(("X-API-Key".to_string(), key.to_string()));
        headers.push(("Authorization".to_string(), format!("Bearer {key}")));
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::KumoMta,
        method: "POST".to_string(),
        url,
        headers,
        body_json: json!({
            "envelope_sender": env.from_email.trim(),
            "recipients": [{ "email": env.to_recipient.trim() }],
            "content": {
                "from": { "email": env.from_email.trim() },
                "subject": env.subject.trim(),
                "text_body": env.text_body,
                "html_body": env.html_body,
            }
        }),
    })
}

pub fn prepare_cf_email_routing_dispatch(
    bridge_secret: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let raw_url = env.region_or_endpoint.as_deref().unwrap_or("https://email-bridge.storeos.in/send");
    let safe_url = validate_public_https_url(raw_url)?;
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !bridge_secret.trim().is_empty() {
        headers.push(("Authorization".to_string(), format!("Bearer {}", bridge_secret.trim())));
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::CloudflareEmailRouting,
        method: "POST".to_string(),
        url: safe_url,
        headers,
        body_json: json!({
            "from": env.from_email.trim(),
            "to": env.to_recipient.trim(),
            "replyTo": env.reply_to,
            "subject": env.subject.trim(),
            "html": env.html_body,
            "text": env.text_body,
            "inReplyTo": env.in_reply_to,
            "references": env.references_header,
        }),
    })
}

pub fn prepare_meta_whatsapp_dispatch(
    access_token: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let token = non_empty_key(access_token, "Meta WhatsApp")?;
    let phone_id = env
        .region_or_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_WA_PHONE_ID",
            message: "WhatsApp Phone Number ID must contain ASCII digits".to_string(),
        })?;
    let digits: String = env.to_recipient.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 10 {
        return Err(EngineError::Validation {
            code: "INVALID_WA_RECIPIENT",
            message: "WhatsApp recipient phone must have >= 10 digits".to_string(),
        });
    }
    let body_json = if let Some(tpl) = env.wa_template.as_ref() {
        json!({
            "messaging_product": "whatsapp",
            "to": digits,
            "type": "template",
            "template": {
                "name": tpl.template_name,
                "language": { "code": tpl.language_code },
                "components": tpl.components,
            }
        })
    } else {
        json!({
            "messaging_product": "whatsapp",
            "to": digits,
            "type": "text",
            "text": { "body": env.text_body }
        })
    };
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::MetaWhatsapp,
        method: "POST".to_string(),
        url: format!("https://graph.facebook.com/v20.0/{phone_id}/messages"),
        headers: vec![
            ("Authorization".to_string(), format!("Bearer {token}")),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json,
    })
}

pub fn prepare_msg91_otp_dispatch(
    authkey: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = non_empty_key(authkey, "MSG91")?;
    let digits: String = env.to_recipient.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 10 {
        return Err(EngineError::Validation {
            code: "INVALID_MSG91_MOBILE",
            message: "MSG91 mobile number requires >= 10 digits".to_string(),
        });
    }
    let is_flow = env.dlt_meta.is_some()
        || (!env.template_key.to_ascii_lowercase().contains("otp")
            && !env.variables.contains_key("otp_code"));
    if is_flow {
        let mut recipient_obj = env.variables.clone();
        recipient_obj.insert("mobiles".to_string(), json!(digits));
        let tpl_id = env
            .dlt_meta
            .as_ref()
            .map(|d| d.dlt_template_id.as_str())
            .or_else(|| {
                env.region_or_endpoint
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(env.template_key.as_str());
        let mut payload = json!({
            "template_id": tpl_id,
            "short_url": "0",
            "recipients": [serde_json::Value::Object(recipient_obj)],
        });
        if let (Some(dlt), Some(obj)) = (env.dlt_meta.as_ref(), payload.as_object_mut()) {
            obj.insert("sender".to_string(), json!(dlt.sender_id));
            obj.insert("pe_id".to_string(), json!(dlt.pe_id));
        }
        return Ok(PreparedHttpDispatch {
            provider: NotificationProviderKind::Msg91Sms,
            method: "POST".to_string(),
            url: "https://control.msg91.com/api/v5/flow/".to_string(),
            headers: vec![
                ("authkey".to_string(), key.to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
            ],
            body_json: payload,
        });
    }
    let otp = match env.variables.get("otp_code") {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if otp.is_empty() {
        return Err(EngineError::Validation {
            code: "MSG91_OTP_REQUIRED",
            message: "MSG91 OTP dispatch requires non-empty 'otp_code' string or integer".into(),
        });
    }
    let mut payload = json!({ "mobile": digits, "otp": otp });
    if let Some(tpl_id) = env.region_or_endpoint.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("template_id".to_string(), json!(tpl_id));
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::Msg91Sms,
        method: "POST".to_string(),
        url: "https://control.msg91.com/api/v5/otp".to_string(),
        headers: vec![
            ("authkey".to_string(), key.to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json: payload,
    })
}

pub fn prepare_local_stub_dispatch(
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::LocalStub,
        method: "POST".to_string(),
        url: "stub://local/dispatch".to_string(),
        headers: vec![("Idempotency-Key".to_string(), env.idempotency_key.clone())],
        body_json: json!({
            "from": env.from_email,
            "to": env.to_recipient,
            "subject": env.subject,
            "template_key": env.template_key,
        }),
    })
}
