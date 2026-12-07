//! Unified DLR & Bounce feedback parsers across Email, Meta WhatsApp, and Twilio SMS webhooks.

use crate::models::{NotificationProviderKind, SuppressionReason};
use crate::providers::email_apis::parse_resend_webhook_feedback;
use crate::providers::traits::{WebhookBounceFeedback, WebhookDisposition};
use serde_json::Value;
use storeos_kernel::security::sanitize::validate_e164_phone_basic;

fn ignored_feedback() -> WebhookBounceFeedback {
    email_fb(WebhookDisposition::Ignored, None, None, None, None, None)
}

fn email_fb(
    disposition: WebhookDisposition,
    external_id: Option<String>,
    email: Option<String>,
    error_code: Option<String>,
    suppression_reason: Option<SuppressionReason>,
    detail: Option<String>,
) -> WebhookBounceFeedback {
    WebhookBounceFeedback {
        disposition,
        external_id,
        email,
        phone: None,
        error_code,
        suppression_reason,
        detail,
    }
}

fn phone_fb(
    disposition: WebhookDisposition,
    external_id: Option<String>,
    phone: Option<String>,
    error_code: Option<String>,
    suppression_reason: Option<SuppressionReason>,
    detail: Option<String>,
) -> WebhookBounceFeedback {
    WebhookBounceFeedback {
        disposition,
        external_id,
        email: None,
        phone,
        error_code,
        suppression_reason,
        detail,
    }
}

fn normalize_phone_e164(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 8 {
        validate_e164_phone_basic(&format!("+{digits}")).ok()
    } else {
        None
    }
}

fn value_as_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_brevo_feedback(payload: &Value) -> WebhookBounceFeedback {
    let ev = payload.get("event").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
    let email = payload.get("email").and_then(|v| v.as_str()).map(|s| s.trim().to_ascii_lowercase());
    let ext = payload.get("message-id").and_then(value_as_string);
    let detail = payload.get("reason").and_then(value_as_string);
    match ev.as_str() {
        "request" | "sent" => email_fb(WebhookDisposition::Sent, ext, email, None, None, detail),
        "delivered" => email_fb(WebhookDisposition::Delivered, ext, email, None, None, detail),
        "opened" | "unique_opened" => email_fb(WebhookDisposition::Read, ext, email, None, None, detail),
        "unsubscribed" => email_fb(
            WebhookDisposition::HardBounce,
            ext,
            email,
            Some(ev),
            Some(SuppressionReason::Unsubscribe),
            detail,
        ),
        "hard_bounce" | "blocked" | "invalid_email" => email_fb(
            WebhookDisposition::HardBounce,
            ext,
            email,
            Some(ev),
            Some(SuppressionReason::Bounce),
            detail,
        ),
        "soft_bounce" | "deferred" => email_fb(WebhookDisposition::SoftBounce, ext, email, Some(ev), None, detail),
        "spam" | "complaint" => email_fb(
            WebhookDisposition::Complaint,
            ext,
            email,
            Some(ev),
            Some(SuppressionReason::Complaint),
            detail,
        ),
        _ => ignored_feedback(),
    }
}

fn parse_zeptomail_feedback(payload: &Value) -> WebhookBounceFeedback {
    let ev = payload
        .get("event_name")
        .and_then(|v| v.as_array().and_then(|a| a.first()).or(Some(v)))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let msg = payload.get("event_message").and_then(|v| v.as_array().and_then(|a| a.first()));
    let email = msg
        .and_then(|m| m.get("email_info"))
        .and_then(|i| i.get("email_address"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());
    let ext = msg.and_then(|m| m.get("request_id")).and_then(value_as_string);
    match ev.as_str() {
        "email_sent" | "sent" => email_fb(WebhookDisposition::Sent, ext, email, None, None, None),
        "delivered" => email_fb(WebhookDisposition::Delivered, ext, email, None, None, None),
        "email_open" | "open" | "read" => email_fb(WebhookDisposition::Read, ext, email, None, None, None),
        "hardbounce" | "hard_bounce" => email_fb(
            WebhookDisposition::HardBounce,
            ext,
            email,
            Some("hardbounce".into()),
            Some(SuppressionReason::Bounce),
            Some("ZeptoMail hard bounce".into()),
        ),
        "softbounce" | "soft_bounce" => email_fb(
            WebhookDisposition::SoftBounce,
            ext,
            email,
            Some("softbounce".into()),
            None,
            Some("ZeptoMail soft bounce".into()),
        ),
        "complaint" | "spam" => email_fb(
            WebhookDisposition::Complaint,
            ext,
            email,
            Some("complaint".into()),
            Some(SuppressionReason::Complaint),
            Some("ZeptoMail spam complaint".into()),
        ),
        _ => ignored_feedback(),
    }
}

fn parse_ses_feedback(payload: &Value) -> WebhookBounceFeedback {
    let decoded_inner;
    let body = if payload.get("Type").and_then(|v| v.as_str()) == Some("Notification") {
        if let Some(raw_msg) = payload.get("Message").and_then(|v| v.as_str()) {
            decoded_inner = serde_json::from_str::<Value>(raw_msg).unwrap_or_else(|_| payload.clone());
            &decoded_inner
        } else {
            payload
        }
    } else {
        payload
    };

    let kind = body
        .get("eventType")
        .or_else(|| body.get("notificationType"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext = body.get("mail").and_then(|m| m.get("messageId")).and_then(value_as_string);
    match kind.as_str() {
        "send" => email_fb(WebhookDisposition::Sent, ext, None, None, None, None),
        "open" => email_fb(WebhookDisposition::Read, ext, None, None, None, None),
        "delivery" => {
            let email = body
                .get("delivery")
                .and_then(|d| d.get("recipients"))
                .and_then(|r| r.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
                .map(|s| s.to_ascii_lowercase());
            email_fb(WebhookDisposition::Delivered, ext, email, None, None, None)
        }
        "bounce" => {
            let b = body.get("bounce");
            let b_type = b.and_then(|v| v.get("bounceType")).and_then(|v| v.as_str()).unwrap_or("");
            let email = b
                .and_then(|v| v.get("bouncedRecipients"))
                .and_then(|r| r.as_array())
                .and_then(|a| a.first())
                .and_then(|o| o.get("emailAddress"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_ascii_lowercase());
            let is_perm = b_type.eq_ignore_ascii_case("Permanent");
            email_fb(
                if is_perm { WebhookDisposition::HardBounce } else { WebhookDisposition::SoftBounce },
                ext,
                email,
                Some(b_type.to_string()).filter(|s| !s.is_empty()),
                is_perm.then_some(SuppressionReason::Bounce),
                Some(format!("SES bounceType={b_type}")),
            )
        }
        "complaint" => {
            let email = body
                .get("complaint")
                .and_then(|v| v.get("complainedRecipients"))
                .and_then(|r| r.as_array())
                .and_then(|a| a.first())
                .and_then(|o| o.get("emailAddress"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_ascii_lowercase());
            email_fb(
                WebhookDisposition::Complaint,
                ext,
                email,
                None,
                Some(SuppressionReason::Complaint),
                Some("SES complaint".into()),
            )
        }
        _ => ignored_feedback(),
    }
}

fn parse_meta_whatsapp_feedback(payload: &Value) -> WebhookBounceFeedback {
    let status_obj = payload
        .get("entry")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|e| e.get("changes"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|c| c.get("value"))
        .and_then(|v| v.get("statuses"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .or_else(|| payload.get("statuses").and_then(|v| v.as_array()).and_then(|a| a.first()));
    let Some(st) = status_obj else {
        return ignored_feedback();
    };
    let status = st.get("status").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
    let ext = st.get("id").and_then(value_as_string);
    let phone = st.get("recipient_id").and_then(value_as_string).and_then(|s| normalize_phone_e164(&s));
    match status.as_str() {
        "sent" => phone_fb(WebhookDisposition::Sent, ext, phone, None, None, None),
        "delivered" => phone_fb(WebhookDisposition::Delivered, ext, phone, None, None, None),
        "read" => phone_fb(WebhookDisposition::Read, ext, phone, None, None, None),
        "failed" => {
            let err0 = st.get("errors").and_then(|v| v.as_array()).and_then(|a| a.first());
            let code = err0.and_then(|e| e.get("code")).and_then(value_as_string);
            let detail = err0.and_then(|e| e.get("title").or_else(|| e.get("message"))).and_then(value_as_string);
            let is_hard = matches!(code.as_deref(), Some("131050" | "131026" | "131051" | "131030"));
            phone_fb(
                if is_hard { WebhookDisposition::HardBounce } else { WebhookDisposition::SoftBounce },
                ext,
                phone,
                code,
                is_hard.then_some(SuppressionReason::Bounce),
                detail,
            )
        }
        _ => ignored_feedback(),
    }
}

fn parse_twilio_sms_feedback(payload: &Value) -> WebhookBounceFeedback {
    let status = payload
        .get("MessageStatus")
        .or_else(|| payload.get("SmsStatus"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext = payload.get("MessageSid").or_else(|| payload.get("SmsSid")).and_then(value_as_string);
    let phone = payload.get("To").and_then(value_as_string).and_then(|s| normalize_phone_e164(&s));
    let code = payload.get("ErrorCode").and_then(value_as_string);
    match status.as_str() {
        "queued" | "sending" | "sent" => phone_fb(WebhookDisposition::Sent, ext, phone, None, None, None),
        "delivered" => phone_fb(WebhookDisposition::Delivered, ext, phone, None, None, None),
        "read" => phone_fb(WebhookDisposition::Read, ext, phone, None, None, None),
        "undelivered" | "failed" => {
            let is_hard = matches!(code.as_deref(), Some("21610" | "21211" | "30006" | "21408"));
            phone_fb(
                if is_hard { WebhookDisposition::HardBounce } else { WebhookDisposition::SoftBounce },
                ext,
                phone,
                code,
                is_hard.then_some(SuppressionReason::Bounce),
                Some(format!("Twilio status={status}")),
            )
        }
        _ => ignored_feedback(),
    }
}

pub fn parse_provider_webhook_feedback(
    kind: NotificationProviderKind,
    payload: &Value,
) -> WebhookBounceFeedback {
    match kind {
        NotificationProviderKind::Resend => parse_resend_webhook_feedback(payload),
        NotificationProviderKind::Brevo => parse_brevo_feedback(payload),
        NotificationProviderKind::ZeptoMail => parse_zeptomail_feedback(payload),
        NotificationProviderKind::AmazonSes => parse_ses_feedback(payload),
        NotificationProviderKind::MetaWhatsapp => parse_meta_whatsapp_feedback(payload),
        NotificationProviderKind::TwilioSms => parse_twilio_sms_feedback(payload),
        _ => ignored_feedback(),
    }
}
