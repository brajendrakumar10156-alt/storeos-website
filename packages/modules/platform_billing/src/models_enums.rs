//! Exhaustive domain enums for `storeos-platform-billing` (`<= 450` lines).

pub use crate::models_enums_ledger::*;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{EngineError, SubscriptionState};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformSubscriptionState {
    Incomplete,
    #[default]
    Trial,
    Active,
    PastDueGrace,
    Halted,
    Canceled,
}

impl PlatformSubscriptionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incomplete => "INCOMPLETE",
            Self::Trial => "TRIAL",
            Self::Active => "ACTIVE",
            Self::PastDueGrace => "PAST_DUE_GRACE",
            Self::Halted => "HALTED",
            Self::Canceled => "CANCELED",
        }
    }

    pub const fn to_store_subscription_state(self) -> SubscriptionState {
        match self {
            Self::Incomplete | Self::Halted | Self::Canceled => SubscriptionState::Halted,
            Self::Trial => SubscriptionState::Trial,
            Self::Active => SubscriptionState::Active,
            Self::PastDueGrace => SubscriptionState::PastDueGrace,
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INCOMPLETE" => Ok(Self::Incomplete),
            "TRIAL" => Ok(Self::Trial),
            "ACTIVE" => Ok(Self::Active),
            "PAST_DUE_GRACE" | "PENDING_GRACE" => Ok(Self::PastDueGrace),
            "HALTED" => Ok(Self::Halted),
            "CANCELED" | "CANCELLED" => Ok(Self::Canceled),
            other => Err(EngineError::Validation {
                code: "INVALID_PLATFORM_SUB_STATE",
                message: format!("Unknown platform subscription state '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformCycleKind {
    Trial,
    Initial,
    Renewal,
    ProrationDelta,
    OverageSettlement,
    ReceivableRecovery,
}

impl PlatformCycleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trial => "TRIAL",
            Self::Initial => "INITIAL",
            Self::Renewal => "RENEWAL",
            Self::ProrationDelta => "PRORATION_DELTA",
            Self::OverageSettlement => "OVERAGE_SETTLEMENT",
            Self::ReceivableRecovery => "RECEIVABLE_RECOVERY",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "TRIAL" => Ok(Self::Trial),
            "INITIAL" => Ok(Self::Initial),
            "RENEWAL" => Ok(Self::Renewal),
            "PRORATION_DELTA" => Ok(Self::ProrationDelta),
            "OVERAGE_SETTLEMENT" => Ok(Self::OverageSettlement),
            "RECEIVABLE_RECOVERY" => Ok(Self::ReceivableRecovery),
            other => Err(EngineError::Validation {
                code: "INVALID_CYCLE_KIND",
                message: format!("Unknown cycle_kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformCycleStatus {
    Scheduled,
    PreDebitNotified,
    AwaitingCustomerAction,
    ChargingMit,
    PaymentPending,
    Paid,
    Retrying,
    Failed,
    Credited,
    Voided,
}

impl PlatformCycleStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "SCHEDULED",
            Self::PreDebitNotified => "PRE_DEBIT_NOTIFIED",
            Self::AwaitingCustomerAction => "AWAITING_CUSTOMER_ACTION",
            Self::ChargingMit => "CHARGING_MIT",
            Self::PaymentPending => "PAYMENT_PENDING",
            Self::Paid => "PAID",
            Self::Retrying => "RETRYING",
            Self::Failed => "FAILED",
            Self::Credited => "CREDITED",
            Self::Voided => "VOIDED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "SCHEDULED" => Ok(Self::Scheduled),
            "PRE_DEBIT_NOTIFIED" => Ok(Self::PreDebitNotified),
            "AWAITING_CUSTOMER_ACTION" => Ok(Self::AwaitingCustomerAction),
            "CHARGING_MIT" => Ok(Self::ChargingMit),
            "PAYMENT_PENDING" => Ok(Self::PaymentPending),
            "PAID" => Ok(Self::Paid),
            "RETRYING" => Ok(Self::Retrying),
            "FAILED" => Ok(Self::Failed),
            "CREDITED" => Ok(Self::Credited),
            "VOIDED" => Ok(Self::Voided),
            other => Err(EngineError::Validation {
                code: "INVALID_CYCLE_STATUS",
                message: format!("Unknown cycle status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformMandateKind {
    #[default]
    UpiAutopay,
    CardSi,
    Enach,
    ExternalGateway,
}

impl PlatformMandateKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpiAutopay => "UPI_AUTOPAY",
            Self::CardSi => "CARD_SI",
            Self::Enach => "ENACH",
            Self::ExternalGateway => "EXTERNAL_GATEWAY",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "UPI_AUTOPAY" => Ok(Self::UpiAutopay),
            "CARD_SI" => Ok(Self::CardSi),
            "ENACH" => Ok(Self::Enach),
            "EXTERNAL_GATEWAY" => Ok(Self::ExternalGateway),
            other => Err(EngineError::Validation {
                code: "INVALID_MANDATE_KIND",
                message: format!("Unknown mandate_kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformMandateStatus {
    #[default]
    PendingAuth,
    Active,
    Paused,
    Revoked,
    Failed,
    Expired,
}

impl PlatformMandateStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingAuth => "PENDING_AUTH",
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::Revoked => "REVOKED",
            Self::Failed => "FAILED",
            Self::Expired => "EXPIRED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING_AUTH" => Ok(Self::PendingAuth),
            "ACTIVE" => Ok(Self::Active),
            "PAUSED" => Ok(Self::Paused),
            "REVOKED" => Ok(Self::Revoked),
            "FAILED" => Ok(Self::Failed),
            "EXPIRED" => Ok(Self::Expired),
            other => Err(EngineError::Validation {
                code: "INVALID_MANDATE_STATUS",
                message: format!("Unknown mandate status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformChargeMode {
    #[default]
    MitAutopay,
    CitCheckout,
    CreditSettled,
    FreeZero,
    B2bNetTerms,
}

impl PlatformChargeMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MitAutopay => "MIT_AUTOPAY",
            Self::CitCheckout => "CIT_CHECKOUT",
            Self::CreditSettled => "CREDIT_SETTLED",
            Self::FreeZero => "FREE_ZERO",
            Self::B2bNetTerms => "B2B_NET_TERMS",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MIT_AUTOPAY" => Ok(Self::MitAutopay),
            "CIT_CHECKOUT" => Ok(Self::CitCheckout),
            "CREDIT_SETTLED" => Ok(Self::CreditSettled),
            "FREE_ZERO" => Ok(Self::FreeZero),
            "B2B_NET_TERMS" => Ok(Self::B2bNetTerms),
            other => Err(EngineError::Validation {
                code: "INVALID_CHARGE_MODE",
                message: format!("Unknown charge_mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformGstTreatment {
    #[default]
    Regular,
    Composition,
    Unregistered,
    SezWp,
    SezWop,
    OverseasExport,
}

impl PlatformGstTreatment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "REGULAR",
            Self::Composition => "COMPOSITION",
            Self::Unregistered => "UNREGISTERED",
            Self::SezWp => "SEZ_WP",
            Self::SezWop => "SEZ_WOP",
            Self::OverseasExport => "OVERSEAS_EXPORT",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "REGULAR" => Ok(Self::Regular),
            "COMPOSITION" => Ok(Self::Composition),
            "UNREGISTERED" | "CONSUMER" => Ok(Self::Unregistered),
            "SEZ_WP" => Ok(Self::SezWp),
            "SEZ_WOP" => Ok(Self::SezWop),
            "OVERSEAS_EXPORT" => Ok(Self::OverseasExport),
            other => Err(EngineError::Validation {
                code: "INVALID_GST_TREATMENT",
                message: format!("Unknown gst_treatment '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformCouponDiscountKind {
    #[default]
    PercentBps,
    FlatMinor,
}

impl PlatformCouponDiscountKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PercentBps => "PERCENT_BPS",
            Self::FlatMinor => "FLAT_MINOR",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PERCENT_BPS" => Ok(Self::PercentBps),
            "FLAT_MINOR" => Ok(Self::FlatMinor),
            other => Err(EngineError::Validation {
                code: "INVALID_COUPON_KIND",
                message: format!("Unknown discount_kind '{other}'"),
            }),
        }
    }
}
