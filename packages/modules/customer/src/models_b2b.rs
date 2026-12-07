//! B2B Company, Member Roles, Credit Ledger, and Double-Entry Store Credit DTOs.

use crate::models::{CustomerStatus, GstCategory};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CompanyId, CompanyMemberId, CurrencyCode, CustomerId, EngineError, ShopId, StoreCreditAccountId,
    StoreCreditTxId, UserId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CompanyRole {
    Admin,
    Approver,
    #[default]
    Buyer,
    Viewer,
}

impl CompanyRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "ADMIN",
            Self::Approver => "APPROVER",
            Self::Buyer => "BUYER",
            Self::Viewer => "VIEWER",
        }
    }

    pub const fn can_approve_orders(self) -> bool {
        matches!(self, Self::Admin | Self::Approver)
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ADMIN" => Ok(Self::Admin),
            "APPROVER" => Ok(Self::Approver),
            "BUYER" => Ok(Self::Buyer),
            "VIEWER" => Ok(Self::Viewer),
            other => Err(EngineError::Validation {
                code: "INVALID_COMPANY_ROLE",
                message: format!("Unknown B2B company role '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CreditTxKind {
    Reserve,
    Capture,
    Release,
    Repayment,
    LimitAdjust,
}

impl CreditTxKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reserve => "RESERVE",
            Self::Capture => "CAPTURE",
            Self::Release => "RELEASE",
            Self::Repayment => "REPAYMENT",
            Self::LimitAdjust => "LIMIT_ADJUST",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RESERVE" => Ok(Self::Reserve),
            "CAPTURE" => Ok(Self::Capture),
            "RELEASE" => Ok(Self::Release),
            "REPAYMENT" => Ok(Self::Repayment),
            "LIMIT_ADJUST" => Ok(Self::LimitAdjust),
            other => Err(EngineError::Validation {
                code: "INVALID_CREDIT_TX_KIND",
                message: format!("Unknown company credit tx kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StoreCreditTxKind {
    Allocate,
    Authorize,
    Capture,
    Release,
    Credit,
    Debit,
    Expire,
}

impl StoreCreditTxKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allocate => "ALLOCATE",
            Self::Authorize => "AUTHORIZE",
            Self::Capture => "CAPTURE",
            Self::Release => "RELEASE",
            Self::Credit => "CREDIT",
            Self::Debit => "DEBIT",
            Self::Expire => "EXPIRE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ALLOCATE" => Ok(Self::Allocate),
            "AUTHORIZE" => Ok(Self::Authorize),
            "CAPTURE" => Ok(Self::Capture),
            "RELEASE" => Ok(Self::Release),
            "CREDIT" => Ok(Self::Credit),
            "DEBIT" => Ok(Self::Debit),
            "EXPIRE" => Ok(Self::Expire),
            other => Err(EngineError::Validation {
                code: "INVALID_STORE_CREDIT_TX",
                message: format!("Unknown store credit tx kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompanyDto {
    pub id: CompanyId,
    pub shop_id: ShopId,
    pub parent_company_id: Option<CompanyId>,
    pub name: String,
    pub gstin: Option<String>,
    pub gstin_masked: Option<String>,
    pub gst_category: GstCategory,
    pub pan_number: Option<String>,
    pub gst_state_code: Option<String>,
    pub tax_exempt: bool,
    pub tax_code: Option<String>,
    pub payment_terms_days: i64,
    pub credit_limit_minor: i64,
    pub used_credit_minor: i64,
    pub available_credit_minor: i64,
    pub overdue_threshold_minor: i64,
    pub overdue_balance_minor: i64,
    pub approval_threshold_minor: Option<i64>,
    pub bypass_credit_check: bool,
    pub status: CustomerStatus,
    pub sales_rep_user_id: Option<UserId>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompanyMemberDto {
    pub id: CompanyMemberId,
    pub shop_id: ShopId,
    pub company_id: CompanyId,
    pub customer_id: CustomerId,
    pub role: CompanyRole,
    pub single_order_limit_minor: Option<i64>,
    pub is_active: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompanyCreditLedgerDto {
    pub id: String,
    pub shop_id: ShopId,
    pub company_id: CompanyId,
    pub tx_kind: CreditTxKind,
    pub amount_minor: i64,
    pub balance_after_minor: i64,
    pub reference_id: Option<String>,
    pub note: Option<String>,
    pub created_by: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditCheckOutcome {
    pub approved: bool,
    pub requires_approver_escalation: bool,
    pub remaining_credit_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreCreditAccountDto {
    pub id: StoreCreditAccountId,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub currency_code: CurrencyCode,
    pub balance_minor: i64,
    pub authorized_minor: i64,
    pub available_minor: i64,
    pub credits_minor: i64,
    pub debits_minor: i64,
    pub expires_at_ms: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreCreditTxDto {
    pub id: StoreCreditTxId,
    pub shop_id: ShopId,
    pub account_id: StoreCreditAccountId,
    pub tx_kind: StoreCreditTxKind,
    pub amount_minor: i64,
    pub balance_after_minor: i64,
    pub reference_id: Option<String>,
    pub reason: String,
    pub created_at_ms: i64,
}
