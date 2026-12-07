//! Exhaustive GMV Fee, Partner & Payout enums extracted to keep `models_enums.rs <= 450` lines.

use serde::{Deserialize, Serialize};
use storeos_kernel::types::EngineError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformFeeMode {
    #[default]
    None,
    PercentBps,
    FlatOrder,
    FlatUnit,
    TieredGmv,
    Sum,
    Greater,
}

impl PlatformFeeMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::PercentBps => "PERCENT_BPS",
            Self::FlatOrder => "FLAT_ORDER",
            Self::FlatUnit => "FLAT_UNIT",
            Self::TieredGmv => "TIERED_GMV",
            Self::Sum => "SUM",
            Self::Greater => "GREATER",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "NONE" => Ok(Self::None),
            "PERCENT_BPS" => Ok(Self::PercentBps),
            "FLAT_ORDER" => Ok(Self::FlatOrder),
            "FLAT_UNIT" => Ok(Self::FlatUnit),
            "TIERED_GMV" => Ok(Self::TieredGmv),
            "SUM" => Ok(Self::Sum),
            "GREATER" => Ok(Self::Greater),
            other => Err(EngineError::Validation {
                code: "INVALID_FEE_MODE",
                message: format!("Unknown platform_fee_mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformFeeScope {
    TenantGateway,
    Tenant,
    Plan,
    #[default]
    Global,
}

impl PlatformFeeScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TenantGateway => "TENANT_GATEWAY",
            Self::Tenant => "TENANT",
            Self::Plan => "PLAN",
            Self::Global => "GLOBAL",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "TENANT_GATEWAY" => Ok(Self::TenantGateway),
            "TENANT" => Ok(Self::Tenant),
            "PLAN" => Ok(Self::Plan),
            "GLOBAL" => Ok(Self::Global),
            other => Err(EngineError::Validation {
                code: "INVALID_FEE_SCOPE",
                message: format!("Unknown fee scope_kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformPartnerKind {
    #[default]
    Creator,
    Affiliate,
    Agency,
}

impl PlatformPartnerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Creator => "CREATOR",
            Self::Affiliate => "AFFILIATE",
            Self::Agency => "AGENCY",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "CREATOR" => Ok(Self::Creator),
            "AFFILIATE" => Ok(Self::Affiliate),
            "AGENCY" => Ok(Self::Agency),
            other => Err(EngineError::Validation {
                code: "INVALID_PARTNER_KIND",
                message: format!("Unknown partner_kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformLedgerStatus {
    #[default]
    Pending,
    Batched,
    Paid,
    Unresolved,
    Superseded,
}

impl PlatformLedgerStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Batched => "BATCHED",
            Self::Paid => "PAID",
            Self::Unresolved => "UNRESOLVED",
            Self::Superseded => "SUPERSEDED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING" => Ok(Self::Pending),
            "BATCHED" => Ok(Self::Batched),
            "PAID" => Ok(Self::Paid),
            "UNRESOLVED" => Ok(Self::Unresolved),
            "SUPERSEDED" => Ok(Self::Superseded),
            other => Err(EngineError::Validation {
                code: "INVALID_LEDGER_STATUS",
                message: format!("Unknown ledger status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlatformPayoutStatus {
    #[default]
    Processing,
    Paid,
    Failed,
    Unresolved,
}

impl PlatformPayoutStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Processing => "PROCESSING",
            Self::Paid => "PAID",
            Self::Failed => "FAILED",
            Self::Unresolved => "UNRESOLVED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PROCESSING" => Ok(Self::Processing),
            "PAID" => Ok(Self::Paid),
            "FAILED" => Ok(Self::Failed),
            "UNRESOLVED" => Ok(Self::Unresolved),
            other => Err(EngineError::Validation {
                code: "INVALID_PAYOUT_STATUS",
                message: format!("Unknown payout status '{other}'"),
            }),
        }
    }
}
