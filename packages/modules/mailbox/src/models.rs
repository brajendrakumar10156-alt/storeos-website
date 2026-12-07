//! Domain DTOs & enums for `storeos-mailbox`:
//! - Strict Dual-Lane Separation (`PlatformTransactional` OTP/Invoice vs `MerchantBranded` / `MerchantInbox`)
//! - Platform-Admin-Gated Inbox Switch (`inbox_enabled: bool`, default `false`) & Credit Ledger
//! - Multi-Provider Adapters (`Resend`, `ZeptoMail`, `AmazonSes`, `ElasticEmail`, etc.)
//! - Unified Website + Email Domain Verification (`DKIM/SPF/DMARC/MX`) & Gmail Forwarding.

pub use crate::models_inbox::*;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    EngineError, MailDomainConfigId, NotificationId, NotificationProviderId,
    NotificationTemplateId, ShopId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NotificationLane {
    /// Platform-managed OTP & GST Invoices (`always on`, never consumes merchant Inbox credits/B2).
    PlatformTransactional,
    /// Merchant custom-domain / BYO store notifications.
    MerchantBranded,
    /// Merchant Support CRM Inbox replies & customer threads (`platform inbox gate + credits`).
    MerchantInbox,
}

impl NotificationLane {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlatformTransactional => "PLATFORM_TRANSACTIONAL",
            Self::MerchantBranded => "MERCHANT_BRANDED",
            Self::MerchantInbox => "MERCHANT_INBOX",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PLATFORM_TRANSACTIONAL" => Ok(Self::PlatformTransactional),
            "MERCHANT_BRANDED" => Ok(Self::MerchantBranded),
            "MERCHANT_INBOX" => Ok(Self::MerchantInbox),
            other => Err(EngineError::Validation {
                code: "INVALID_NOTIFICATION_LANE",
                message: format!("Unknown notification lane '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NotificationChannel {
    Email,
    Whatsapp,
    Sms,
    Webhook,
}

impl NotificationChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "EMAIL",
            Self::Whatsapp => "WHATSAPP",
            Self::Sms => "SMS",
            Self::Webhook => "WEBHOOK",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "EMAIL" => Ok(Self::Email),
            "WHATSAPP" => Ok(Self::Whatsapp),
            "SMS" => Ok(Self::Sms),
            "WEBHOOK" => Ok(Self::Webhook),
            other => Err(EngineError::Validation {
                code: "INVALID_NOTIFICATION_CHANNEL",
                message: format!("Unknown notification channel '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NotificationProviderKind {
    Resend,
    ZeptoMail,
    AmazonSes,
    ElasticEmail,
    Brevo,
    SendGrid,
    KumoMta,
    CloudflareEmailRouting,
    MetaWhatsapp,
    Msg91Sms,
    Fast2Sms,
    TwilioSms,
    CustomEmailBridge,
    CustomSmsBridge,
    CustomWhatsappBridge,
    LocalStub,
}

impl NotificationProviderKind {
    pub const fn allows_platform_secret(self) -> bool {
        !matches!(
            self,
            Self::CustomEmailBridge
                | Self::CustomSmsBridge
                | Self::CustomWhatsappBridge
                | Self::LocalStub
        )
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Resend => "RESEND",
            Self::ZeptoMail => "ZEPTOMAIL",
            Self::AmazonSes => "AMAZON_SES",
            Self::ElasticEmail => "ELASTIC_EMAIL",
            Self::Brevo => "BREVO",
            Self::SendGrid => "SENDGRID",
            Self::KumoMta => "KUMOMTA",
            Self::CloudflareEmailRouting => "CLOUDFLARE_EMAIL_ROUTING",
            Self::MetaWhatsapp => "META_WHATSAPP",
            Self::Msg91Sms => "MSG91_SMS",
            Self::Fast2Sms => "FAST2SMS",
            Self::TwilioSms => "TWILIO_SMS",
            Self::CustomEmailBridge => "CUSTOM_EMAIL_BRIDGE",
            Self::CustomSmsBridge => "CUSTOM_SMS_BRIDGE",
            Self::CustomWhatsappBridge => "CUSTOM_WHATSAPP_BRIDGE",
            Self::LocalStub => "LOCAL_STUB",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RESEND" => Ok(Self::Resend),
            "ZEPTOMAIL" | "ZEPTO_MAIL" => Ok(Self::ZeptoMail),
            "AMAZON_SES" | "SES" => Ok(Self::AmazonSes),
            "ELASTIC_EMAIL" | "ELASTICEMAIL" => Ok(Self::ElasticEmail),
            "BREVO" => Ok(Self::Brevo),
            "SENDGRID" | "SEND_GRID" => Ok(Self::SendGrid),
            "KUMOMTA" | "KUMO_MTA" => Ok(Self::KumoMta),
            "CLOUDFLARE_EMAIL_ROUTING" | "CF_EMAIL" => Ok(Self::CloudflareEmailRouting),
            "META_WHATSAPP" | "WHATSAPP" => Ok(Self::MetaWhatsapp),
            "MSG91_SMS" | "MSG91" => Ok(Self::Msg91Sms),
            "FAST2SMS" | "FAST2_SMS" => Ok(Self::Fast2Sms),
            "TWILIO_SMS" | "TWILIO" => Ok(Self::TwilioSms),
            "CUSTOM_EMAIL_BRIDGE" => Ok(Self::CustomEmailBridge),
            "CUSTOM_SMS_BRIDGE" => Ok(Self::CustomSmsBridge),
            "CUSTOM_WHATSAPP_BRIDGE" => Ok(Self::CustomWhatsappBridge),
            "LOCAL_STUB" | "STUB" => Ok(Self::LocalStub),
            other => Err(EngineError::Validation {
                code: "INVALID_MAIL_PROVIDER",
                message: format!("Unknown mail/notification provider '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NotificationStatus {
    Pending,
    Success,
    Failed,
    Suppressed,
}

impl NotificationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Success => "SUCCESS",
            Self::Failed => "FAILED",
            Self::Suppressed => "SUPPRESSED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING" => Ok(Self::Pending),
            "SUCCESS" | "DELIVERED" | "SENT" => Ok(Self::Success),
            "FAILED" => Ok(Self::Failed),
            "SUPPRESSED" | "BOUNCED" => Ok(Self::Suppressed),
            other => Err(EngineError::Validation {
                code: "INVALID_NOTIFICATION_STATUS",
                message: format!("Unknown notification status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MailMxMode {
    ExternalCoexist,
    CloudflareForward,
    ResendInbound,
    ManagedInbox,
}

impl MailMxMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExternalCoexist => "EXTERNAL_COEXIST",
            Self::CloudflareForward => "CLOUDFLARE_FORWARD",
            Self::ResendInbound => "RESEND_INBOUND",
            Self::ManagedInbox => "MANAGED_INBOX",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "EXTERNAL_COEXIST" => Ok(Self::ExternalCoexist),
            "CLOUDFLARE_FORWARD" => Ok(Self::CloudflareForward),
            "RESEND_INBOUND" => Ok(Self::ResendInbound),
            "MANAGED_INBOX" => Ok(Self::ManagedInbox),
            other => Err(EngineError::Validation {
                code: "INVALID_MAIL_MX_MODE",
                message: format!("Unknown MX mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DnsVerificationStatus {
    Pending,
    Verified,
    Failed,
}

impl DnsVerificationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Verified => "VERIFIED",
            Self::Failed => "FAILED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING" => Ok(Self::Pending),
            "VERIFIED" => Ok(Self::Verified),
            "FAILED" => Ok(Self::Failed),
            other => Err(EngineError::Validation {
                code: "INVALID_DNS_STATUS",
                message: format!("Unknown DNS status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MailThreadStatus {
    Open,
    Pending,
    Closed,
    Archived,
}

impl MailThreadStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Pending => "PENDING",
            Self::Closed => "CLOSED",
            Self::Archived => "ARCHIVED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "OPEN" => Ok(Self::Open),
            "PENDING" => Ok(Self::Pending),
            "CLOSED" => Ok(Self::Closed),
            "ARCHIVED" => Ok(Self::Archived),
            other => Err(EngineError::Validation {
                code: "INVALID_THREAD_STATUS",
                message: format!("Unknown mail thread status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SuppressionReason {
    Bounce,
    Complaint,
    Unsubscribe,
    ManualBlock,
}

impl SuppressionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bounce => "BOUNCE",
            Self::Complaint => "COMPLAINT",
            Self::Unsubscribe => "UNSUBSCRIBE",
            Self::ManualBlock => "MANUAL_BLOCK",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "BOUNCE" => Ok(Self::Bounce),
            "COMPLAINT" => Ok(Self::Complaint),
            "UNSUBSCRIBE" => Ok(Self::Unsubscribe),
            "MANUAL_BLOCK" => Ok(Self::ManualBlock),
            other => Err(EngineError::Validation {
                code: "INVALID_SUPPRESSION_REASON",
                message: format!("Unknown suppression reason '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsRecordSpec {
    pub role: String,
    pub record_type: String,
    pub name: String,
    pub value: String,
    pub priority: Option<u16>,
    pub status: DnsVerificationStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreMailPolicyDto {
    pub shop_id: ShopId,
    pub mail_pool_slot: String,
    pub inbox_enabled: bool,
    pub inbox_credits: i64,
    pub storage_quota_bytes: i64,
    pub used_b2_bytes: i64,
    pub min_msg_charge_bytes: i64,
    pub max_stored_messages: i64,
    pub stored_msg_count: i64,
    pub otp_daily_limit: i64,
    pub forwarding_enabled: bool,
    pub forwarding_fallback_on_exhausted: bool,
    pub forwarding_target_email: Option<String>,
    pub forwarding_verified: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MailDomainConfigDto {
    pub id: MailDomainConfigId,
    pub shop_id: ShopId,
    pub host: String,
    pub website_cname_target: String,
    pub website_txt_name: String,
    pub website_txt_value: String,
    pub website_status: DnsVerificationStatus,
    pub email_provider: NotificationProviderKind,
    pub external_domain_id: Option<String>,
    pub dkim_records: Vec<DnsRecordSpec>,
    pub spf_record: String,
    pub dmarc_record: String,
    pub mx_mode: MailMxMode,
    pub email_status: DnsVerificationStatus,
    pub default_from_email: Option<String>,
    pub reply_to_email: Option<String>,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotificationProviderConfigDto {
    pub id: NotificationProviderId,
    pub shop_id: ShopId,
    pub provider: NotificationProviderKind,
    pub channel: NotificationChannel,
    pub is_byo: bool,
    pub is_platform_lane: bool,
    pub is_enabled: bool,
    pub from_email: Option<String>,
    pub from_name: Option<String>,
    pub region_or_endpoint: Option<String>,
    pub has_secret: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotificationRecordDto {
    pub id: NotificationId,
    pub shop_id: ShopId,
    pub idempotency_key: String,
    pub lane: NotificationLane,
    pub channel: NotificationChannel,
    pub provider: NotificationProviderKind,
    pub is_byo: bool,
    pub credit_deducted: i64,
    pub template_key: String,
    pub from_addr: String,
    pub to_masked: String,
    pub status: NotificationStatus,
    pub external_id: Option<String>,
    pub error_message: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotificationTemplateDto {
    pub id: NotificationTemplateId,
    pub shop_id: ShopId,
    pub template_key: String,
    pub locale_code: String,
    pub channel: NotificationChannel,
    pub subject_tpl: String,
    pub html_tpl: String,
    pub text_tpl: String,
    pub is_active: bool,
    pub updated_at_ms: i64,
}
