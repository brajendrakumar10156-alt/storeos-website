//! Inbox threads, messages, aliases, suppressions, and outbound webhook DTOs.

use crate::models::MailThreadStatus;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    EmailSuppressionId, MailAliasId, MailDomainConfigId, MailMessageId, MailThreadId, ShopId,
    WebhookDeliveryId, WebhookEndpointId,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailAliasDto {
    pub id: MailAliasId,
    pub shop_id: ShopId,
    pub domain_id: Option<MailDomainConfigId>,
    pub alias_email: String,
    pub display_name: String,
    pub forward_to_email: Option<String>,
    pub auto_reply_text: Option<String>,
    pub is_enabled: bool,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailThreadDto {
    pub id: MailThreadId,
    pub shop_id: ShopId,
    pub thread_key: String,
    pub rfc_root_msg_id: Option<String>,
    pub customer_email: String,
    pub order_id: Option<String>,
    pub subject: String,
    pub snippet_160: String,
    pub status: MailThreadStatus,
    pub assigned_staff_id: Option<String>,
    pub message_count: i64,
    pub last_message_at_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailMessageDto {
    pub id: MailMessageId,
    pub shop_id: ShopId,
    pub thread_id: MailThreadId,
    pub direction: String,
    pub message_id_header: Option<String>,
    pub in_reply_to: Option<String>,
    pub from_addr: String,
    pub to_addr: String,
    pub subject: String,
    pub snippet_160: String,
    pub body_b2_key: String,
    pub body_sha256: String,
    pub compressed_bytes: i64,
    pub raw_bytes: i64,
    pub attachment_keys: Vec<String>,
    pub credit_deducted: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HydratedMailMessageDto {
    pub meta: MailMessageDto,
    pub body_text: String,
    pub body_html_sanitized: Option<String>,
    pub attachment_stream_paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmailSuppressionDto {
    pub id: EmailSuppressionId,
    pub shop_id: ShopId,
    pub email: String,
    pub reason: crate::models::SuppressionReason,
    pub source_provider: String,
    pub detail: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebhookEndpointDto {
    pub id: WebhookEndpointId,
    pub shop_id: ShopId,
    pub target_url: String,
    pub event_globs: Vec<String>,
    pub is_enabled: bool,
    pub has_secret: bool,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebhookDeliveryDto {
    pub id: WebhookDeliveryId,
    pub shop_id: ShopId,
    pub endpoint_id: WebhookEndpointId,
    pub event_name: String,
    pub payload: Map<String, Value>,
    pub signature_header: String,
    pub status: String,
    pub http_status: Option<i64>,
    pub attempts: i64,
    pub next_retry_at_ms: i64,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IngestOutcome {
    StoredInVault {
        thread: Box<MailThreadDto>,
        message: Box<MailMessageDto>,
        credit_deducted: i64,
        charged_b2_bytes: i64,
    },
    ForwardedFallback {
        forward_to_email: String,
        reason: String,
    },
    AutoReplyLoopDropped {
        reason: String,
    },
}
