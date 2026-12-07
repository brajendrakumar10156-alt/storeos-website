//! Input DTOs for Notification policies, routes, CustomChannelBridge, DLT/WA templates, rules, prefs, bell, digests & relays.

use crate::models::{
    BridgePresetKind, EmailDeliveryMode, OrchestratorChannel, RuleAudienceType,
    TemplateApprovalStatus,
};
use crate::models_ops::DigestCadence;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CustomerId, InAppNotificationId, NotificationRuleId, SecretString, UserId,
};
use storeos_mailbox::NotificationProviderKind;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateMerchantPolicyInput {
    pub email_delivery_mode: Option<EmailDeliveryMode>,
    pub byo_sms_enabled: Option<bool>,
    pub byo_whatsapp_enabled: Option<bool>,
    pub india_dlt_enabled: Option<bool>,
    pub dlt_principal_entity_id: Option<String>,
    pub meta_whatsapp_24h_enforced: Option<bool>,
    pub quiet_hours_enabled: Option<bool>,
    pub quiet_hours_start_min: Option<i64>,
    pub quiet_hours_end_min: Option<i64>,
    pub store_timezone: Option<String>,
    pub multiseller_dedup_enabled: Option<bool>,
    pub admin_failure_bell_enabled: Option<bool>,
    // Strictly rejected in `update_merchant_policy` if merchant attempts to mutate PlatformAdmin fields
    pub attempt_platform_otp_enabled: Option<bool>,
    pub attempt_store_email_sending_enabled: Option<bool>,
    pub attempt_branded_sender_enabled: Option<bool>,
    pub attempt_allow_platform_email_fallback: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetPlatformNotificationPolicyInput {
    pub platform_otp_enabled: Option<bool>,
    pub store_email_sending_enabled: Option<bool>,
    pub branded_sender_enabled: Option<bool>,
    pub allow_platform_email_fallback: Option<bool>,
    pub email_delivery_mode: Option<EmailDeliveryMode>,
    pub platform_otp_daily_cap: Option<i64>,
    pub otp_per_recipient_daily_limit: Option<i64>,
    pub otp_per_ip_10m_limit: Option<i64>,
    pub platform_email_priority: Option<Vec<NotificationProviderKind>>,
    pub high_bounce_pause_threshold_bps: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertProviderRouteInput {
    pub channel: OrchestratorChannel,
    pub provider_handle: String,
    pub mailbox_provider: NotificationProviderKind,
    pub is_byo: bool,
    pub priority_rank: i64,
    pub is_enabled: bool,
    pub rate_per_min_cap: i64,
}

#[derive(Clone, Debug)]
pub struct RegisterCustomBridgeInput {
    pub name: String,
    pub preset_kind: BridgePresetKind,
    pub channel: OrchestratorChannel,
    pub endpoint_url: String,
    pub auth_token: SecretString,
    pub auth_header_name: Option<String>,
    pub hmac_header_name: Option<String>,
    pub body_auth_token_field: Option<String>,
    pub custom_headers: Vec<(String, String)>,
    pub payload_template: Option<String>,
    pub dlt_pe_id: Option<String>,
    pub dlt_sender_id: Option<String>,
    pub dlt_template_id: Option<String>,
    pub is_enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertDltOrWaTemplateInput {
    pub template_key: String,
    pub locale_code: Option<String>,
    pub channel: OrchestratorChannel,
    pub pe_id: Option<String>,
    pub telemarketer_id: Option<String>,
    pub sender_id: Option<String>,
    pub dlt_template_id: Option<String>,
    pub dlt_category: Option<String>,
    pub body_text: String,
    pub wa_template_name: Option<String>,
    pub wa_category: Option<String>,
    pub approval_status: TemplateApprovalStatus,
    pub variables_sample: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertNotificationRuleInput {
    pub rule_id: Option<NotificationRuleId>,
    pub name: String,
    pub event_glob: String,
    pub is_credential_safe: bool,
    pub sort_order: i64,
    pub stop_processing: bool,
    pub is_enabled: bool,
    pub pre_condition_json: Option<String>,
    pub post_condition_json: Option<String>,
    pub audience_type: RuleAudienceType,
    pub audience_role_key: Option<String>,
    pub channel_cascade: Vec<OrchestratorChannel>,
    pub template_key: String,
    pub topic_key: Option<String>,
    pub delay_secs: i64,
    pub cooldown_secs: i64,
    pub order_group_dedup: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPreferenceInput {
    pub customer_id: Option<CustomerId>,
    pub target_recipient: String,
    pub channel: OrchestratorChannel,
    pub topic_key: String,
    pub opted_in: bool,
    pub locale_code: Option<String>,
    pub timezone: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateInAppInput {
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
    pub failure_group_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListInAppQuery {
    pub surface: String,
    pub cursor_created_at_ms: Option<i64>,
    pub cursor_id: Option<InAppNotificationId>,
    pub limit: i64,
}

#[derive(Clone, Debug)]
pub struct RegisterPushSubscriptionInput {
    pub subscriber_type: String,
    pub subscriber_id: String,
    pub endpoint_url: String,
    pub p256dh_key: String,
    pub auth_secret: SecretString,
    pub user_agent: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertDigestScheduleInput {
    pub recipient_user_id: UserId,
    pub recipient_email: String,
    pub recipient_role_permissions: Vec<String>,
    pub cadence: DigestCadence,
    pub timezone: String,
    pub is_enabled: bool,
}
