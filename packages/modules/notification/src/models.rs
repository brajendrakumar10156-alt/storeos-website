//! Core Notification DTOs, enums (`strum` + `bitflags`), and SaaS policy structures (Part 1).

use bitflags::bitflags;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CustomBridgeId, NotificationRuleId, NotificationProviderRouteId, ShopId, UlidId,
};
use storeos_mailbox::{NotificationLane, NotificationProviderKind};
use strum::{Display, EnumString};

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ChannelMask: u32 {
        const EMAIL = 1 << 0;
        const SMS = 1 << 1;
        const WHATSAPP = 1 << 2;
        const IN_APP = 1 << 3;
        const WEB_PUSH = 1 << 4;
        const WEBHOOK = 1 << 5;
        const SELLER_FEED = 1 << 6;
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Display,
    EnumString,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum OrchestratorChannel {
    Email,
    Sms,
    Whatsapp,
    Webhook,
    InApp,
    WebPush,
    SellerFeed,
}

impl OrchestratorChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "EMAIL",
            Self::Sms => "SMS",
            Self::Whatsapp => "WHATSAPP",
            Self::Webhook => "WEBHOOK",
            Self::InApp => "IN_APP",
            Self::WebPush => "WEB_PUSH",
            Self::SellerFeed => "SELLER_FEED",
        }
    }

    pub const fn to_mailbox_channel(self) -> Option<storeos_mailbox::NotificationChannel> {
        match self {
            Self::Email => Some(storeos_mailbox::NotificationChannel::Email),
            Self::Sms => Some(storeos_mailbox::NotificationChannel::Sms),
            Self::Whatsapp => Some(storeos_mailbox::NotificationChannel::Whatsapp),
            Self::Webhook => Some(storeos_mailbox::NotificationChannel::Webhook),
            Self::InApp | Self::WebPush | Self::SellerFeed => None,
        }
    }

    pub const fn bit(self) -> ChannelMask {
        match self {
            Self::Email => ChannelMask::EMAIL,
            Self::Sms => ChannelMask::SMS,
            Self::Whatsapp => ChannelMask::WHATSAPP,
            Self::Webhook => ChannelMask::WEBHOOK,
            Self::InApp => ChannelMask::IN_APP,
            Self::WebPush => ChannelMask::WEB_PUSH,
            Self::SellerFeed => ChannelMask::SELLER_FEED,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum EmailDeliveryMode {
    PlatformOtpOnlySandbox,
    PlatformManaged,
    MerchantByoOnly,
    ByoPreferredWithPlatformFallback,
}

impl EmailDeliveryMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlatformOtpOnlySandbox => "PLATFORM_OTP_ONLY_SANDBOX",
            Self::PlatformManaged => "PLATFORM_MANAGED",
            Self::MerchantByoOnly => "MERCHANT_BYO_ONLY",
            Self::ByoPreferredWithPlatformFallback => "BYO_PREFERRED_WITH_PLATFORM_FALLBACK",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum BridgePresetKind {
    GenericWebhook,
    GoogleAppsScriptEmail,
    WatiWhatsapp,
    InteraktWhatsapp,
    GupshupSms,
    #[strum(serialize = "FAST2SMS_CUSTOM")]
    Fast2SmsCustom,
    BrevoRelay,
}

impl BridgePresetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GenericWebhook => "GENERIC_WEBHOOK",
            Self::GoogleAppsScriptEmail => "GOOGLE_APPS_SCRIPT_EMAIL",
            Self::WatiWhatsapp => "WATI_WHATSAPP",
            Self::InteraktWhatsapp => "INTERAKT_WHATSAPP",
            Self::GupshupSms => "GUPSHUP_SMS",
            Self::Fast2SmsCustom => "FAST2SMS_CUSTOM",
            Self::BrevoRelay => "BREVO_RELAY",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum RuleAudienceType {
    Buyer,
    Seller,
    AdminUser,
    StaffRole,
    PlatformAdmin,
    ExplicitRecipient,
}

impl RuleAudienceType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Buyer => "BUYER",
            Self::Seller => "SELLER",
            Self::AdminUser => "ADMIN_USER",
            Self::StaffRole => "STAFF_ROLE",
            Self::PlatformAdmin => "PLATFORM_ADMIN",
            Self::ExplicitRecipient => "EXPLICIT_RECIPIENT",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum TemplateApprovalStatus {
    Pending,
    Approved,
    Rejected,
}

impl TemplateApprovalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Approved => "APPROVED",
            Self::Rejected => "REJECTED",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoreNotificationPolicyDto {
    pub shop_id: ShopId,
    pub platform_otp_enabled: bool,
    pub store_email_sending_enabled: bool,
    pub branded_sender_enabled: bool,
    pub allow_platform_email_fallback: bool,
    pub email_delivery_mode: EmailDeliveryMode,
    pub platform_otp_daily_cap: i64,
    pub otp_per_recipient_daily_limit: i64,
    pub otp_per_ip_10m_limit: i64,
    pub platform_email_priority: Vec<NotificationProviderKind>,
    pub high_bounce_pause_threshold_bps: i64,
    pub byo_sms_enabled: bool,
    pub byo_whatsapp_enabled: bool,
    pub india_dlt_enabled: bool,
    pub dlt_principal_entity_id: Option<String>,
    pub meta_whatsapp_24h_enforced: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start_min: i64,
    pub quiet_hours_end_min: i64,
    pub store_timezone: String,
    pub multiseller_dedup_enabled: bool,
    pub admin_failure_bell_enabled: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationProviderRouteDto {
    pub id: NotificationProviderRouteId,
    pub shop_id: ShopId,
    pub channel: OrchestratorChannel,
    pub provider_handle: String,
    pub mailbox_provider: NotificationProviderKind,
    pub is_byo: bool,
    pub priority_rank: i64,
    pub is_enabled: bool,
    pub rate_per_min_cap: i64,
    pub breaker_state: String,
    pub failure_streak: i64,
    pub cooldown_until_ms: Option<i64>,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomChannelBridgeDto {
    pub id: CustomBridgeId,
    pub shop_id: ShopId,
    pub name: String,
    pub preset_kind: BridgePresetKind,
    pub channel: OrchestratorChannel,
    pub mailbox_provider: NotificationProviderKind,
    pub endpoint_url: String,
    pub auth_header_name: Option<String>,
    pub hmac_header_name: Option<String>,
    pub body_auth_token_field: Option<String>,
    pub custom_headers: Vec<(String, String)>,
    pub payload_template: Option<String>,
    pub dlt_pe_id: Option<String>,
    pub dlt_sender_id: Option<String>,
    pub dlt_template_id: Option<String>,
    pub is_enabled: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DltAndWaTemplateDto {
    pub id: UlidId,
    pub shop_id: ShopId,
    pub template_key: String,
    pub locale_code: String,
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
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationRuleDto {
    pub id: NotificationRuleId,
    pub shop_id: ShopId,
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
    pub topic_key: String,
    pub delay_secs: i64,
    pub cooldown_secs: i64,
    pub order_group_dedup: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneChoice {
    Mailbox(NotificationLane),
    LocalBellOrPush,
}
