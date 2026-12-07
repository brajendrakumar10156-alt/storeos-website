//! Unified `NotificationProvider` dispatch envelope, HTTP transport port,
//! and standardized provider webhook bounce/delivery feedback DTOs.

use crate::models::{NotificationProviderKind, SuppressionReason};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use storeos_kernel::types::{BoxLocal, EngineError, SecretString};

pub type PlatformSecretsMap = BTreeMap<NotificationProviderKind, SecretString>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedInlineAttachment {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DltDispatchMeta {
    pub pe_id: String,
    pub telemarketer_id: Option<String>,
    pub sender_id: String,
    pub dlt_template_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhatsappTemplatePayload {
    pub template_name: String,
    pub language_code: String,
    pub components: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomBridgeDispatchSpec {
    pub endpoint_url: String,
    pub auth_header_name: Option<String>,
    pub hmac_header_name: Option<String>,
    pub body_auth_token_field: Option<String>,
    pub custom_headers: Vec<(String, String)>,
    pub payload_template: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DispatchEnvelope {
    pub idempotency_key: String,
    pub from_email: String,
    pub from_name: Option<String>,
    pub to_recipient: String,
    pub reply_to: Option<String>,
    pub subject: String,
    pub html_body: String,
    pub text_body: String,
    pub in_reply_to: Option<String>,
    pub references_header: Option<String>,
    pub template_key: String,
    pub region_or_endpoint: Option<String>,
    pub variables: Map<String, Value>,
    pub extra_headers: Vec<(String, String)>,
    pub inline_attachments: Vec<ResolvedInlineAttachment>,
    pub dlt_meta: Option<DltDispatchMeta>,
    pub wa_template: Option<WhatsappTemplatePayload>,
    pub custom_bridge: Option<CustomBridgeDispatchSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedHttpDispatch {
    pub provider: NotificationProviderKind,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body_json: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WebhookDisposition {
    Sent,
    Delivered,
    Read,
    SoftBounce,
    HardBounce,
    Complaint,
    InboundReceived,
    Ignored,
}

pub(crate) fn require_non_empty_secret<'a>(
    raw: &'a str,
    label: &str,
) -> Result<&'a str, EngineError> {
    let t = raw.trim();
    if t.is_empty() {
        return Err(EngineError::Unauthorized(format!(
            "{label} API credential missing"
        )));
    }
    Ok(t)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookBounceFeedback {
    pub disposition: WebhookDisposition,
    pub external_id: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub error_code: Option<String>,
    pub suppression_reason: Option<SuppressionReason>,
    pub detail: Option<String>,
}

/// Portable outbound HTTP transport abstraction (`worker::Fetch` on edge, mock in native tests).
pub trait NotificationHttpTransport {
    fn execute_json<'a>(
        &'a self,
        req: PreparedHttpDispatch,
    ) -> BoxLocal<'a, (u16, Value)>;
}

#[derive(Default)]
pub struct MemoryNotificationTransport {
    pub recorded: RefCell<Vec<PreparedHttpDispatch>>,
    pub next_external_id: RefCell<Option<String>>,
    pub force_status: RefCell<Option<u16>>,
}

impl NotificationHttpTransport for MemoryNotificationTransport {
    fn execute_json<'a>(&'a self, req: PreparedHttpDispatch) -> BoxLocal<'a, (u16, Value)> {
        Box::pin(async move {
            self.recorded.borrow_mut().push(req);
            let status = self.force_status.borrow().unwrap_or(200);
            let ext = self
                .next_external_id
                .borrow()
                .clone()
                .unwrap_or_else(|| "msg_mem_01".to_string());
            Ok((status, serde_json::json!({ "id": ext, "status": "ok" })))
        })
    }
}

pub fn prepare_provider_dispatch(
    kind: NotificationProviderKind,
    secret_plain: &str,
    env: &DispatchEnvelope,
    now_ms: i64,
) -> Result<PreparedHttpDispatch, EngineError> {
    match kind {
        NotificationProviderKind::Resend => crate::providers::prepare_resend_dispatch(secret_plain, env),
        NotificationProviderKind::ZeptoMail => crate::providers::prepare_zeptomail_dispatch(secret_plain, env),
        NotificationProviderKind::AmazonSes => crate::providers::prepare_ses_v2_dispatch(secret_plain, env, now_ms),
        NotificationProviderKind::ElasticEmail => crate::providers::prepare_elastic_email_dispatch(secret_plain, env),
        NotificationProviderKind::Brevo => crate::providers::prepare_brevo_dispatch(secret_plain, env),
        NotificationProviderKind::SendGrid => crate::providers::prepare_sendgrid_dispatch(secret_plain, env),
        NotificationProviderKind::KumoMta => crate::providers::prepare_kumomta_dispatch(secret_plain, env),
        NotificationProviderKind::CloudflareEmailRouting => crate::providers::prepare_cf_email_routing_dispatch(secret_plain, env),
        NotificationProviderKind::MetaWhatsapp => crate::providers::prepare_meta_whatsapp_dispatch(secret_plain, env),
        NotificationProviderKind::Msg91Sms => crate::providers::prepare_msg91_otp_dispatch(secret_plain, env),
        NotificationProviderKind::Fast2Sms => crate::providers::prepare_fast2sms_dispatch(secret_plain, env),
        NotificationProviderKind::TwilioSms => crate::providers::prepare_twilio_sms_dispatch(secret_plain, env),
        NotificationProviderKind::CustomEmailBridge
        | NotificationProviderKind::CustomSmsBridge
        | NotificationProviderKind::CustomWhatsappBridge => {
            crate::providers::prepare_custom_bridge_dispatch(kind, secret_plain, env, now_ms)
        }
        NotificationProviderKind::LocalStub => crate::providers::prepare_local_stub_dispatch(env),
    }
}
