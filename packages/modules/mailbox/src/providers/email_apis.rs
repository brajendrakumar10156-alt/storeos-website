//! Primary Transactional & Enterprise Email Providers:
//! - **Resend** (`POST /emails` + `Idempotency-Key`, `/domains`, `/domains/:id/verify`, webhook bounce parse)
//! - **ZeptoMail** (`api.zeptomail.in/v1.1/email`, `Zoho-enczapikey`)
//! - **Amazon SES v2** (`email.{region}.amazonaws.com/v2/email/outbound-emails` + SigV4 authorization)
//! - **Elastic Email v4** (`api.elasticemail.com/v4/emails/transactional`, `X-ElasticEmail-ApiKey`).

use crate::models::{NotificationProviderKind, SuppressionReason};
use crate::providers::traits::{
    require_non_empty_secret, DispatchEnvelope, PreparedHttpDispatch, WebhookBounceFeedback,
    WebhookDisposition,
};
use serde_json::{json, Map, Value};
use storeos_file::epoch_secs_to_aws_date_and_amz;
use storeos_kernel::security::hmac::{compute_hmac_sha256_bytes, sha256_hex};
use storeos_kernel::types::EngineError;

pub fn prepare_resend_dispatch(
    api_key: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = require_non_empty_secret(api_key, "Resend")?;
    let from = match &env.from_name {
        Some(n) if !n.trim().is_empty() => format!("{} <{}>", n.trim(), env.from_email.trim()),
        _ => env.from_email.trim().to_string(),
    };
    let custom_hdrs = crate::providers::custom_and_sms::collect_safe_email_headers(env)?;
    let mut body = json!({
        "from": from,
        "to": [env.to_recipient.trim()],
        "subject": env.subject.trim(),
        "html": env.html_body,
        "text": env.text_body,
    });
    if let Some(obj) = body.as_object_mut() {
        if let Some(rt) = env.reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
            obj.insert("reply_to".to_string(), Value::String(rt.trim().to_string()));
        }
        if !custom_hdrs.is_empty() {
            obj.insert("headers".to_string(), Value::Object(custom_hdrs));
        }
        if !env.inline_attachments.is_empty() {
            let atts: Vec<Value> = env
                .inline_attachments
                .iter()
                .map(|a| json!({ "filename": a.file_name, "content": a.content_base64 }))
                .collect();
            obj.insert("attachments".to_string(), Value::Array(atts));
        }
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::Resend,
        method: "POST".to_string(),
        url: "https://api.resend.com/emails".to_string(),
        headers: vec![
            ("Authorization".to_string(), format!("Bearer {key}")),
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Idempotency-Key".to_string(), env.idempotency_key.clone()),
        ],
        body_json: body,
    })
}

pub fn build_resend_domain_create_request(
    api_key: &str,
    domain_host: &str,
    region: Option<&str>,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = require_non_empty_secret(api_key, "Resend")?;
    let mut body = json!({ "name": domain_host.trim().to_ascii_lowercase() });
    if let Some(r) = region.map(str::trim).filter(|s| !s.is_empty())
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("region".to_string(), Value::String(r.to_string()));
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::Resend,
        method: "POST".to_string(),
        url: "https://api.resend.com/domains".to_string(),
        headers: vec![
            ("Authorization".to_string(), format!("Bearer {key}")),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json: body,
    })
}

pub fn build_resend_domain_verify_request(
    api_key: &str,
    resend_domain_id: &str,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = require_non_empty_secret(api_key, "Resend")?;
    let clean_id = resend_domain_id.trim();
    if clean_id.is_empty() || !clean_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err(EngineError::Validation {
            code: "INVALID_RESEND_DOMAIN_ID",
            message: "Invalid external Resend domain identifier".to_string(),
        });
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::Resend,
        method: "POST".to_string(),
        url: format!("https://api.resend.com/domains/{clean_id}/verify"),
        headers: vec![
            ("Authorization".to_string(), format!("Bearer {key}")),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json: json!({}),
    })
}

pub fn parse_resend_webhook_feedback(payload: &Value) -> WebhookBounceFeedback {
    let ev_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
    let data = payload.get("data").unwrap_or(&Value::Null);
    let email = data
        .get("to")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let ext_id = data.get("email_id").and_then(Value::as_str).map(ToString::to_string);
    let bounce_type = data
        .get("bounce")
        .and_then(|b| b.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");

    match ev_type {
        "email.sent" => WebhookBounceFeedback {
            disposition: WebhookDisposition::Sent,
            external_id: ext_id,
            email,
            phone: None,
            error_code: None,
            suppression_reason: None,
            detail: Some("sent".to_string()),
        },
        "email.delivered" => WebhookBounceFeedback {
            disposition: WebhookDisposition::Delivered,
            external_id: ext_id,
            email,
            phone: None,
            error_code: None,
            suppression_reason: None,
            detail: Some("delivered".to_string()),
        },
        "email.opened" | "email.read" => WebhookBounceFeedback {
            disposition: WebhookDisposition::Read,
            external_id: ext_id,
            email,
            phone: None,
            error_code: None,
            suppression_reason: None,
            detail: Some("opened".to_string()),
        },
        "email.bounced" => {
            let is_soft = bounce_type.eq_ignore_ascii_case("Transient");
            WebhookBounceFeedback {
                disposition: if is_soft {
                    WebhookDisposition::SoftBounce
                } else {
                    WebhookDisposition::HardBounce
                },
                external_id: ext_id,
                email,
                phone: None,
                error_code: if bounce_type.is_empty() {
                    None
                } else {
                    Some(bounce_type.to_string())
                },
                suppression_reason: if is_soft { None } else { Some(SuppressionReason::Bounce) },
                detail: Some(format!("bounce:{bounce_type}")),
            }
        }
        "email.complained" => WebhookBounceFeedback {
            disposition: WebhookDisposition::Complaint,
            external_id: ext_id,
            email,
            phone: None,
            error_code: None,
            suppression_reason: Some(SuppressionReason::Complaint),
            detail: Some("spam_complaint".to_string()),
        },
        "email.received" => WebhookBounceFeedback {
            disposition: WebhookDisposition::InboundReceived,
            external_id: ext_id,
            email,
            phone: None,
            error_code: None,
            suppression_reason: None,
            detail: Some("inbound_received".to_string()),
        },
        _ => WebhookBounceFeedback {
            disposition: WebhookDisposition::Ignored,
            external_id: ext_id,
            email,
            phone: None,
            error_code: None,
            suppression_reason: None,
            detail: None,
        },
    }
}

pub fn prepare_zeptomail_dispatch(
    token: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let raw = require_non_empty_secret(token, "ZeptoMail")?;
    let auth = if raw.starts_with("Zoho-enczapikey") {
        raw.to_string()
    } else {
        format!("Zoho-enczapikey {raw}")
    };
    let endpoint = match env
        .region_or_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => "https://api.zeptomail.in/v1.1/email".to_string(),
        Some(s) if s.contains("://") || s.starts_with('/') || s.contains('.') => {
            storeos_kernel::security::sanitize::validate_public_https_url(s)?
        }
        Some("com" | "us" | "us-east-1") => "https://api.zeptomail.com/v1.1/email".to_string(),
        Some("eu" | "eu-west-1" | "eu-central-1") => {
            "https://api.zeptomail.eu/v1.1/email".to_string()
        }
        Some("au") => "https://api.zeptomail.com.au/v1.1/email".to_string(),
        Some("jp") => "https://api.zeptomail.jp/v1.1/email".to_string(),
        Some("ca") => "https://api.zeptomail.ca/v1.1/email".to_string(),
        Some("in" | "ap-south-1") => "https://api.zeptomail.in/v1.1/email".to_string(),
        Some(other) => {
            return Err(EngineError::Validation {
                code: "INVALID_ZEPTOMAIL_ENDPOINT",
                message: format!(
                    "ZeptoMail region_or_endpoint '{other}' must be a valid public HTTPS URL or region slug"
                ),
            });
        }
    };
    let custom_hdrs = crate::providers::custom_and_sms::collect_safe_email_headers(env)?;
    let mut body = json!({
        "from": {
            "address": env.from_email.trim(),
            "name": env.from_name.as_deref().unwrap_or("StoreOS").trim()
        },
        "to": [{ "email_address": { "address": env.to_recipient.trim() } }],
        "subject": env.subject.trim(),
        "htmlbody": env.html_body,
        "textbody": env.text_body,
    });
    if let Some(obj) = body.as_object_mut() {
        if let Some(rt) = env.reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
            obj.insert("reply_to".into(), json!([{ "address": rt.trim() }]));
        }
        if !custom_hdrs.is_empty() {
            obj.insert("mime_headers".into(), Value::Object(custom_hdrs));
        }
        if !env.inline_attachments.is_empty() {
            let atts: Vec<Value> = env
                .inline_attachments
                .iter()
                .map(|a| json!({ "name": a.file_name, "content": a.content_base64, "mime_type": a.content_type }))
                .collect();
            obj.insert("attachments".into(), Value::Array(atts));
        }
    }
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::ZeptoMail,
        method: "POST".to_string(),
        url: endpoint.to_string(),
        headers: vec![
            ("Authorization".to_string(), auth),
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Accept".to_string(), "application/json".to_string()),
        ],
        body_json: body,
    })
}

/// Amazon SES v2 JSON SendEmail (`access_key:secret_key` sealed in provider secret + AWS SigV4 signature).
pub fn prepare_ses_v2_dispatch(
    sealed_pair: &str,
    env: &DispatchEnvelope,
    now_ms: i64,
) -> Result<PreparedHttpDispatch, EngineError> {
    let raw = require_non_empty_secret(sealed_pair, "Amazon SES")?;
    let (access_key, secret_key) = raw.split_once(':').ok_or_else(|| EngineError::Validation {
        code: "INVALID_SES_CREDENTIALS",
        message: "Amazon SES secret must be formatted as '<ACCESS_KEY>:<SECRET_KEY>'".to_string(),
    })?;
    let region = env
        .region_or_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .unwrap_or("ap-south-1");
    let host = format!("email.{region}.amazonaws.com");
    let custom_hdrs = crate::providers::custom_and_sms::collect_safe_email_headers(env)?;
    let mut simple = json!({
        "Subject": { "Data": env.subject.trim(), "Charset": "UTF-8" },
        "Body": {
            "Text": { "Data": env.text_body, "Charset": "UTF-8" },
            "Html": { "Data": env.html_body, "Charset": "UTF-8" }
        }
    });
    if let Some(simple_obj) = simple.as_object_mut() {
        if !custom_hdrs.is_empty() {
            let ses_hdrs: Vec<Value> = custom_hdrs
                .into_iter()
                .map(|(k, v)| json!({ "Name": k, "Value": v }))
                .collect();
            simple_obj.insert("Headers".into(), Value::Array(ses_hdrs));
        }
        if !env.inline_attachments.is_empty() {
            let atts: Vec<Value> = env
                .inline_attachments
                .iter()
                .map(|a| json!({
                    "FileName": a.file_name,
                    "ContentType": a.content_type,
                    "RawContent": a.content_base64
                }))
                .collect();
            simple_obj.insert("Attachments".into(), Value::Array(atts));
        }
    }
    let mut body = json!({
        "FromEmailAddress": env.from_email.trim(),
        "Destination": { "ToAddresses": [env.to_recipient.trim()] },
        "Content": { "Simple": simple }
    });
    if let Some(rt) = env.reply_to.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("ReplyToAddresses".into(), json!([rt]));
    }
    let body_bytes = serde_json::to_vec(&body).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let payload_hash = sha256_hex(&body_bytes);
    let (date_stamp, amz_date) = epoch_secs_to_aws_date_and_amz(now_ms / 1_000)?;
    let canon_hdrs = format!("content-type:application/json\nhost:{host}\nx-amz-date:{amz_date}\n");
    let signed_hdrs = "content-type;host;x-amz-date";
    let canonical_req = format!(
        "POST\n/v2/email/outbound-emails\n\n{canon_hdrs}\n{signed_hdrs}\n{payload_hash}"
    );
    let scope = format!("{date_stamp}/{region}/ses/aws4_request");
    let sts = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha256_hex(canonical_req.as_bytes()));
    let k_date = compute_hmac_sha256_bytes(format!("AWS4{}", secret_key.trim()).as_bytes(), date_stamp.as_bytes())?;
    let k_region = compute_hmac_sha256_bytes(&k_date, region.as_bytes())?;
    let k_svc = compute_hmac_sha256_bytes(&k_region, b"ses")?;
    let k_sign = compute_hmac_sha256_bytes(&k_svc, b"aws4_request")?;
    let sig = hex::encode(compute_hmac_sha256_bytes(&k_sign, sts.as_bytes())?);
    let auth = format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_hdrs}, Signature={sig}", access_key.trim());

    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::AmazonSes,
        method: "POST".to_string(),
        url: format!("https://{host}/v2/email/outbound-emails"),
        headers: vec![
            ("Authorization".to_string(), auth),
            ("Content-Type".to_string(), "application/json".to_string()),
            ("X-Amz-Date".to_string(), amz_date),
        ],
        body_json: body,
    })
}

/// Elastic Email v4 REST Transactional endpoint (`https://api.elasticemail.com/v4/emails/transactional`).
pub fn prepare_elastic_email_dispatch(
    api_key: &str,
    env: &DispatchEnvelope,
) -> Result<PreparedHttpDispatch, EngineError> {
    let key = require_non_empty_secret(api_key, "Elastic Email")?;
    let from = match &env.from_name {
        Some(n) if !n.trim().is_empty() => format!("{} <{}>", n.trim(), env.from_email.trim()),
        _ => env.from_email.trim().to_string(),
    };
    let mut custom_hdrs = Map::new();
    if let Some(irt) = env.in_reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
        custom_hdrs.insert("In-Reply-To".to_string(), Value::String(irt.trim().to_string()));
    }
    let body = json!({
        "Recipients": { "To": [env.to_recipient.trim()] },
        "Content": {
            "From": from,
            "ReplyTo": env.reply_to.as_deref().unwrap_or(&env.from_email).trim(),
            "Subject": env.subject.trim(),
            "Body": [
                { "ContentType": "HTML", "Content": env.html_body, "Charset": "utf-8" },
                { "ContentType": "PlainText", "Content": env.text_body, "Charset": "utf-8" }
            ],
            "Headers": custom_hdrs
        }
    });
    Ok(PreparedHttpDispatch {
        provider: NotificationProviderKind::ElasticEmail,
        method: "POST".to_string(),
        url: "https://api.elasticemail.com/v4/emails/transactional".to_string(),
        headers: vec![
            ("X-ElasticEmail-ApiKey".to_string(), key.to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body_json: body,
    })
}
