//! Request input DTOs for `storeos-mailbox` services.

use crate::models::{
    MailMxMode, MailThreadStatus, NotificationChannel, NotificationLane,
    NotificationProviderKind, SuppressionReason,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    MailDomainConfigId, MailThreadId, NotificationProviderId, SecretString, WebhookDeliveryId,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetPlatformInboxPolicyInput {
    pub inbox_enabled: bool,
    pub mail_pool_slot: Option<String>,
    pub storage_quota_bytes: Option<i64>,
    pub min_msg_charge_bytes: Option<i64>,
    pub max_stored_messages: Option<i64>,
    pub otp_daily_limit: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GrantInboxCreditsInput {
    pub credits_delta: i64,
    pub reason: String,
    pub reference_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigureForwardingInput {
    pub forwarding_enabled: bool,
    pub forwarding_fallback_on_exhausted: bool,
    pub forwarding_target_email: Option<String>,
    pub mark_verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterMailDomainInput {
    pub host: String,
    pub email_provider: NotificationProviderKind,
    pub mx_mode: MailMxMode,
    pub default_from_email: Option<String>,
    pub reply_to_email: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfirmDomainVerificationInput {
    pub domain_id: MailDomainConfigId,
    pub verify_website: bool,
    pub verify_email: bool,
    pub external_domain_id: Option<String>,
    pub dkim_value_override: Option<String>,
    #[serde(default)]
    pub observed_txt_records: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertProviderConfigInput {
    pub provider: NotificationProviderKind,
    pub channel: NotificationChannel,
    pub is_byo: bool,
    pub is_platform_lane: bool,
    pub is_enabled: bool,
    pub from_email: Option<String>,
    pub from_name: Option<String>,
    pub region_or_endpoint: Option<String>,
    pub api_secret: Option<SecretString>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DispatchTransactionalInput {
    pub idempotency_key: String,
    pub lane: NotificationLane,
    pub channel: NotificationChannel,
    pub preferred_provider: Option<NotificationProviderKind>,
    pub use_byo_if_configured: bool,
    pub to_recipient: String,
    pub template_key: String,
    pub locale_code: Option<String>,
    #[serde(default)]
    pub variables: Map<String, Value>,
    pub from_email_override: Option<String>,
    pub reply_to_override: Option<String>,
    pub is_otp: bool,
    pub attachments: Vec<InlineAttachmentRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InlineAttachmentRef {
    pub file_name: String,
    pub content_type: String,
    pub b2_object_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertTemplateInput {
    pub template_key: String,
    pub locale_code: String,
    pub channel: NotificationChannel,
    pub subject_tpl: String,
    pub html_tpl: String,
    pub text_tpl: String,
    pub is_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertMailAliasInput {
    pub alias_email: String,
    pub display_name: String,
    pub domain_id: Option<MailDomainConfigId>,
    pub forward_to_email: Option<String>,
    pub auto_reply_text: Option<String>,
    pub is_enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IngestInboundEmailInput {
    pub raw_mime_rfc5322: Option<String>,
    pub from_email: Option<String>,
    pub to_email: Option<String>,
    pub subject: Option<String>,
    pub body_text: Option<String>,
    pub body_html: Option<String>,
    pub message_id_header: Option<String>,
    pub in_reply_to: Option<String>,
    pub references_header: Option<String>,
    pub auto_submitted_header: Option<String>,
    pub attachment_keys: Vec<String>,
    pub order_id_hint: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplyThreadInput {
    pub thread_id: MailThreadId,
    pub from_alias_email: String,
    pub body_text: String,
    pub body_html: Option<String>,
    #[serde(default)]
    pub attachment_keys: Vec<String>,
    pub use_byo_provider: bool,
    pub provider_id: Option<NotificationProviderId>,
    pub reply_bridge_domain: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterWebhookInput {
    pub target_url: String,
    pub event_globs: Vec<String>,
    pub signing_secret: SecretString,
    pub is_enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordWebhookAttemptInput {
    pub delivery_id: WebhookDeliveryId,
    pub http_status: Option<i64>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddSuppressionInput {
    pub email: String,
    pub reason: SuppressionReason,
    pub source_provider: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateThreadStatusInput {
    pub thread_id: MailThreadId,
    pub status: MailThreadStatus,
    pub assigned_staff_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DispatchOrchestratedInput {
    pub base: DispatchTransactionalInput,
    pub strict_byo_only: bool,
    pub allow_custom_from: bool,
    pub from_name_override: Option<String>,
    pub custom_bridge_secret: Option<SecretString>,
    pub pre_rendered_subject: Option<String>,
    pub pre_rendered_html: Option<String>,
    pub pre_rendered_text: Option<String>,
    pub extra_headers: Vec<(String, String)>,
    pub inline_attachments: Vec<crate::providers::ResolvedInlineAttachment>,
    pub dlt_meta: Option<crate::providers::DltDispatchMeta>,
    pub wa_template: Option<crate::providers::WhatsappTemplatePayload>,
    pub custom_bridge: Option<crate::providers::CustomBridgeDispatchSpec>,
}
