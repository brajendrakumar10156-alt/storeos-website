//! Structured failure classification (`FailureCode`) for durable retries vs permanent quarantine.

use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Display,
    EnumString,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum FailureCode {
    DailyQuotaExceeded,
    HardBounce,
    Complaint,
    OptedOut,
    DltValidationFailed,
    #[strum(serialize = "WHATSAPP_24H_WINDOW_CLOSED")]
    Whatsapp24hWindowClosed,
    SsrfBlocked,
    MissingByoCredential,
    Unauthorized,
    SandboxHeld,
    BotShieldBlocked,
    RateLimited,
    #[strum(serialize = "PROVIDER_429")]
    Provider429,
    #[strum(serialize = "PROVIDER_5XX")]
    Provider5xx,
    NetworkTimeout,
    UnknownPermanent,
}

impl FailureCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DailyQuotaExceeded => "DAILY_QUOTA_EXCEEDED",
            Self::HardBounce => "HARD_BOUNCE",
            Self::Complaint => "COMPLAINT",
            Self::OptedOut => "OPTED_OUT",
            Self::DltValidationFailed => "DLT_VALIDATION_FAILED",
            Self::Whatsapp24hWindowClosed => "WHATSAPP_24H_WINDOW_CLOSED",
            Self::SsrfBlocked => "SSRF_BLOCKED",
            Self::MissingByoCredential => "MISSING_BYO_CREDENTIAL",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::SandboxHeld => "SANDBOX_HELD",
            Self::BotShieldBlocked => "BOT_SHIELD_BLOCKED",
            Self::RateLimited => "RATE_LIMITED",
            Self::Provider429 => "PROVIDER_429",
            Self::Provider5xx => "PROVIDER_5XX",
            Self::NetworkTimeout => "NETWORK_TIMEOUT",
            Self::UnknownPermanent => "UNKNOWN_PERMANENT",
        }
    }

    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::RateLimited | Self::Provider429 | Self::Provider5xx | Self::NetworkTimeout
        )
    }

    pub const fn from_http_status(status: u16) -> Self {
        match status {
            401 | 403 => Self::Unauthorized,
            404 | 410 | 422 => Self::UnknownPermanent,
            429 => Self::Provider429,
            500..=599 => Self::Provider5xx,
            _ => Self::UnknownPermanent,
        }
    }
}
