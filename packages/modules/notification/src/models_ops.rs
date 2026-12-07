//! Notification DTOs (Part 2: jobs, delivery logs, prefs, bell feed, push, relays, digests, event envelope).

use crate::errors::FailureCode;
use crate::models::{OrchestratorChannel, RuleAudienceType};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    BoxLocal, CustomBridgeId, CustomerId, InAppNotificationId, MessageRelayId,
    NotificationDeliveryLogId, NotificationDigestId, NotificationJobId, NotificationPrefId,
    NotificationRuleId, PhoneSuppressionId, PushSubscriptionId, SecretString, ShopId,
};
use storeos_mailbox::{NotificationProviderKind, SuppressionReason};
use strum::{Display, EnumString};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Display, EnumString,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum NotificationJobStatus {
    Pending,
    DeferredQuiet,
    SandboxHeld,
    Processing,
    Sent,
    Delivered,
    Read,
    FailedRetryable,
    DeadLetter,
    Suppressed,
    Cancelled,
}

impl NotificationJobStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::DeferredQuiet => "DEFERRED_QUIET",
            Self::SandboxHeld => "SANDBOX_HELD",
            Self::Processing => "PROCESSING",
            Self::Sent => "SENT",
            Self::Delivered => "DELIVERED",
            Self::Read => "READ",
            Self::FailedRetryable => "FAILED_RETRYABLE",
            Self::DeadLetter => "DEAD_LETTER",
            Self::Suppressed => "SUPPRESSED",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub const fn delivery_rank(self) -> i64 {
        match self {
            Self::Pending | Self::DeferredQuiet | Self::SandboxHeld => 0,
            Self::Processing => 1,
            Self::Sent => 2,
            Self::Delivered => 3,
            Self::Read => 4,
            Self::FailedRetryable | Self::Suppressed | Self::Cancelled => 5,
            Self::DeadLetter => 6,
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Delivered | Self::Read | Self::DeadLetter | Self::Suppressed | Self::Cancelled | Self::SandboxHeld
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum DigestCadence {
    Daily,
    Weekly,
    Monthly,
    Quarterly,
}

impl DigestCadence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "DAILY",
            Self::Weekly => "WEEKLY",
            Self::Monthly => "MONTHLY",
            Self::Quarterly => "QUARTERLY",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SmsEncoding {
    Gsm7,
    Ucs2,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationJobDto {
    pub id: NotificationJobId,
    pub shop_id: ShopId,
    pub idempotency_key: String,
    pub rule_id: Option<NotificationRuleId>,
    pub event_name: String,
    pub trigger_type: Option<String>,
    pub resource_type: Option<String>,
    pub resource_id: Option<String>,
    pub receiver_id: Option<String>,
    pub order_group_id: Option<String>,
    pub seller_id: Option<String>,
    pub channel: OrchestratorChannel,
    pub topic_key: String,
    pub is_marketing: bool,
    pub is_otp: bool,
    pub recipient_masked: String,
    pub template_key: String,
    pub locale_code: String,
    pub preferred_provider: Option<NotificationProviderKind>,
    pub original_notification_id: Option<NotificationJobId>,
    pub status: NotificationJobStatus,
    pub delivery_rank: i64,
    pub failure_code: Option<FailureCode>,
    pub is_byo: bool,
    pub attempts: i64,
    pub max_attempts: i64,
    pub next_run_at_ms: i64,
    pub external_id: Option<String>,
    pub mailbox_notification_id: Option<String>,
    pub has_ephemeral_secret: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationDeliveryLogDto {
    pub id: NotificationDeliveryLogId,
    pub shop_id: ShopId,
    pub job_id: NotificationJobId,
    pub attempt_no: i64,
    pub channel: OrchestratorChannel,
    pub provider_handle: String,
    pub status: NotificationJobStatus,
    pub delivery_rank: i64,
    pub failure_code: Option<FailureCode>,
    pub external_id: Option<String>,
    pub http_status: Option<i64>,
    pub sms_encoding: Option<String>,
    pub sms_segments: Option<i64>,
    pub payload_redacted_json: Value,
    pub detail: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationPreferenceDto {
    pub id: NotificationPrefId,
    pub shop_id: ShopId,
    pub customer_id: Option<CustomerId>,
    pub channel: OrchestratorChannel,
    pub topic_key: String,
    pub opted_in: bool,
    pub locale_code: String,
    pub timezone: String,
    pub updated_source: String,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PhoneSuppressionDto {
    pub id: PhoneSuppressionId,
    pub shop_id: ShopId,
    pub phone_e164: String,
    pub reason: SuppressionReason,
    pub source_provider: String,
    pub detail: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InAppNotificationDto {
    pub id: InAppNotificationId,
    pub shop_id: ShopId,
    pub surface: String,
    pub recipient_user_id: Option<String>,
    pub recipient_seller_id: Option<String>,
    pub recipient_customer_id: Option<CustomerId>,
    pub category: String,
    pub title: String,
    pub body: String,
    pub action_url: Option<String>,
    pub required_privileges: Vec<String>,
    pub admin_only: bool,
    pub is_failure_group: bool,
    pub failure_group_key: Option<String>,
    pub occurrence_count: i64,
    pub is_read: bool,
    pub read_at_ms: Option<i64>,
    pub dismissed_at_ms: Option<i64>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PushSubscriptionDto {
    pub id: PushSubscriptionId,
    pub shop_id: ShopId,
    pub subscriber_type: String,
    pub subscriber_id: String,
    pub endpoint_url: String,
    pub p256dh_key: String,
    pub is_active: bool,
    pub failure_count: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageRelayDto {
    pub id: MessageRelayId,
    pub shop_id: ShopId,
    pub order_id: String,
    pub seller_id: String,
    pub customer_id: CustomerId,
    pub buyer_alias_email: String,
    pub seller_alias_email: String,
    pub closes_at_ms: i64,
    pub is_closed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationDigestScheduleDto {
    pub id: NotificationDigestId,
    pub shop_id: ShopId,
    pub recipient_user_id: String,
    pub recipient_role_permissions: Vec<String>,
    pub cadence: DigestCadence,
    pub timezone: String,
    pub is_enabled: bool,
    pub auto_backed_off: bool,
    pub last_active_at_ms: i64,
    pub last_sent_at_ms: Option<i64>,
    pub next_run_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct CreateNotificationItemInput {
    pub idempotency_key: String,
    pub to_recipient: String,
    pub channel: OrchestratorChannel,
    pub template_key: String,
    pub locale_code: Option<String>,
    pub timezone: Option<String>,
    pub data: Map<String, Value>,
    pub ephemeral_secrets: std::collections::BTreeMap<String, SecretString>,
    pub ephemeral_secrets_flag: bool,
    pub trigger_type: Option<String>,
    pub resource_type: Option<String>,
    pub resource_id: Option<String>,
    pub receiver_id: Option<String>,
    pub order_group_id: Option<String>,
    pub seller_id: Option<String>,
    pub topic_key: String,
    pub is_marketing: bool,
    pub is_otp: bool,
    pub dpdp_marketing_consented: bool,
    pub preferred_provider: Option<NotificationProviderKind>,
    pub bridge_id: Option<CustomBridgeId>,
    pub rule_id: Option<NotificationRuleId>,
    pub original_notification_id: Option<NotificationJobId>,
    pub delay_until_ms: Option<i64>,
    pub client_ip_hash: Option<String>,
    pub bot_challenge_verified: bool,
    pub from_email_override: Option<String>,
    pub from_name_override: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NotificationEventEnvelope {
    pub event_name: String,
    pub pre_snapshot: Value,
    pub post_snapshot: Value,
    pub order_group_id: Option<String>,
    pub seller_targets: Vec<EventAudienceTarget>,
    pub buyer_target: Option<EventAudienceTarget>,
    pub admin_targets: Vec<EventAudienceTarget>,
    pub no_notification: bool,
    pub dpdp_marketing_consented: bool,
    pub locale_code: Option<String>,
    pub timezone: Option<String>,
}

#[derive(Clone, Debug)]
pub struct EventAudienceTarget {
    pub audience_type: RuleAudienceType,
    pub receiver_id: String,
    pub role_key: Option<String>,
    pub seller_id: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DigestMetricsSnapshot {
    pub orders_count: i64,
    pub gross_revenue_display: Option<String>,
    pub pending_fulfillments: i64,
    pub open_disputes: i64,
    pub new_customers: i64,
    pub low_stock_skus: i64,
}

pub trait DigestDataProvider {
    fn fetch_shop_digest_metrics<'a>(
        &'a self,
        shop_id: &'a ShopId,
        since_ms: i64,
        until_ms: i64,
    ) -> BoxLocal<'a, DigestMetricsSnapshot>;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationBatchResult {
    pub items: Vec<NotificationJobDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BellFeedPage {
    pub items: Vec<InAppNotificationDto>,
    pub unread_count: i64,
    pub next_cursor: Option<(i64, String)>,
}
