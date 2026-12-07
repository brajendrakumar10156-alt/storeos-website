//! Domain enums for `storeos-subscription`:
//! Plan kinds, Item kinds, Invoice timing, Mandates, Subscription FSM, and Cycle FSM.

use serde::{Deserialize, Serialize};
use storeos_kernel::types::EngineError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlanKind {
    #[default]
    Plan,
    Addon,
    Bundle,
}

impl PlanKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "PLAN",
            Self::Addon => "ADDON",
            Self::Bundle => "BUNDLE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PLAN" => Ok(Self::Plan),
            "ADDON" => Ok(Self::Addon),
            "BUNDLE" => Ok(Self::Bundle),
            other => Err(EngineError::Validation {
                code: "INVALID_PLAN_KIND",
                message: format!("Unknown plan_kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlanItemKind {
    #[default]
    BaseItem,
    Addon,
    ShippingSurcharge,
}

impl PlanItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BaseItem => "BASE_ITEM",
            Self::Addon => "ADDON",
            Self::ShippingSurcharge => "SHIPPING_SURCHARGE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "BASE_ITEM" => Ok(Self::BaseItem),
            "ADDON" => Ok(Self::Addon),
            "SHIPPING_SURCHARGE" => Ok(Self::ShippingSurcharge),
            other => Err(EngineError::Validation {
                code: "INVALID_PLAN_ITEM_KIND",
                message: format!("Unknown item_kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InvoiceTiming {
    #[default]
    BeginningOfPeriod,
    EndOfPeriod,
    DaysBeforeStart,
}

impl InvoiceTiming {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BeginningOfPeriod => "BEGINNING_OF_PERIOD",
            Self::EndOfPeriod => "END_OF_PERIOD",
            Self::DaysBeforeStart => "DAYS_BEFORE_START",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "BEGINNING_OF_PERIOD" => Ok(Self::BeginningOfPeriod),
            "END_OF_PERIOD" => Ok(Self::EndOfPeriod),
            "DAYS_BEFORE_START" => Ok(Self::DaysBeforeStart),
            other => Err(EngineError::Validation {
                code: "INVALID_INVOICE_TIMING",
                message: format!("Unknown invoice_timing '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MandateKind {
    UpiAutopay,
    Enach,
    CardMit,
    WalletAutopay,
    InvoiceOnly,
}

impl MandateKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpiAutopay => "UPI_AUTOPAY",
            Self::Enach => "ENACH",
            Self::CardMit => "CARD_MIT",
            Self::WalletAutopay => "WALLET_AUTOPAY",
            Self::InvoiceOnly => "INVOICE_ONLY",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "UPI_AUTOPAY" => Ok(Self::UpiAutopay),
            "ENACH" => Ok(Self::Enach),
            "CARD_MIT" => Ok(Self::CardMit),
            "WALLET_AUTOPAY" => Ok(Self::WalletAutopay),
            "INVOICE_ONLY" => Ok(Self::InvoiceOnly),
            other => Err(EngineError::Validation {
                code: "INVALID_MANDATE_KIND",
                message: format!("Unknown mandate_kind '{other}'"),
            }),
        }
    }

    pub const fn supports_mit_debit(self) -> bool {
        !matches!(self, Self::InvoiceOnly)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MandateUsageMode {
    SingleUse,
    #[default]
    MultiUse,
}

impl MandateUsageMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SingleUse => "SINGLE_USE",
            Self::MultiUse => "MULTI_USE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "SINGLE_USE" => Ok(Self::SingleUse),
            "MULTI_USE" => Ok(Self::MultiUse),
            other => Err(EngineError::Validation {
                code: "INVALID_MANDATE_USAGE",
                message: format!("Unknown mandate usage_mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MandateStatus {
    PendingAuth,
    Active,
    Paused,
    Exhausted,
    Revoked,
    Expired,
    Failed,
}

impl MandateStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingAuth => "PENDING_AUTH",
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::Exhausted => "EXHAUSTED",
            Self::Revoked => "REVOKED",
            Self::Expired => "EXPIRED",
            Self::Failed => "FAILED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING_AUTH" => Ok(Self::PendingAuth),
            "ACTIVE" => Ok(Self::Active),
            "PAUSED" => Ok(Self::Paused),
            "EXHAUSTED" => Ok(Self::Exhausted),
            "REVOKED" => Ok(Self::Revoked),
            "EXPIRED" => Ok(Self::Expired),
            "FAILED" => Ok(Self::Failed),
            other => Err(EngineError::Validation {
                code: "INVALID_MANDATE_STATUS",
                message: format!("Unknown mandate status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SubscriptionStatus {
    Incomplete,
    Trialing,
    Active,
    Paused,
    PastDue,
    Unpaid,
    Canceled,
    Expired,
    Completed,
}

impl SubscriptionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incomplete => "INCOMPLETE",
            Self::Trialing => "TRIALING",
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::PastDue => "PAST_DUE",
            Self::Unpaid => "UNPAID",
            Self::Canceled => "CANCELED",
            Self::Expired => "EXPIRED",
            Self::Completed => "COMPLETED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INCOMPLETE" => Ok(Self::Incomplete),
            "TRIALING" => Ok(Self::Trialing),
            "ACTIVE" => Ok(Self::Active),
            "PAUSED" => Ok(Self::Paused),
            "PAST_DUE" => Ok(Self::PastDue),
            "UNPAID" => Ok(Self::Unpaid),
            "CANCELED" | "CANCELLED" => Ok(Self::Canceled),
            "EXPIRED" => Ok(Self::Expired),
            "COMPLETED" => Ok(Self::Completed),
            other => Err(EngineError::Validation {
                code: "INVALID_SUBSCRIPTION_STATUS",
                message: format!("Unknown subscription status '{other}'"),
            }),
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Canceled | Self::Expired | Self::Completed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CycleKind {
    Trial,
    Initial,
    Renewal,
    ProrationDelta,
    Manual,
}

impl CycleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trial => "TRIAL",
            Self::Initial => "INITIAL",
            Self::Renewal => "RENEWAL",
            Self::ProrationDelta => "PRORATION_DELTA",
            Self::Manual => "MANUAL",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "TRIAL" => Ok(Self::Trial),
            "INITIAL" => Ok(Self::Initial),
            "RENEWAL" => Ok(Self::Renewal),
            "PRORATION_DELTA" => Ok(Self::ProrationDelta),
            "MANUAL" => Ok(Self::Manual),
            other => Err(EngineError::Validation {
                code: "INVALID_CYCLE_KIND",
                message: format!("Unknown cycle_kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CycleStatus {
    Scheduled,
    PreDebitNotified,
    AwaitingCustomerAction,
    ChargingMit,
    PaymentPending,
    Paid,
    Retrying,
    Failed,
    Skipped,
    Credited,
    Voided,
}

impl CycleStatus {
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
            Self::Skipped => "SKIPPED",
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
            "SKIPPED" => Ok(Self::Skipped),
            "CREDITED" => Ok(Self::Credited),
            "VOIDED" => Ok(Self::Voided),
            other => Err(EngineError::Validation {
                code: "INVALID_CYCLE_STATUS",
                message: format!("Unknown cycle status '{other}'"),
            }),
        }
    }
}
