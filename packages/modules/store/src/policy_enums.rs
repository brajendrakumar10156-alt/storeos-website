//! B2B/B2C policy & domain enums for `storeos-store`.

use serde::{Deserialize, Serialize};
use storeos_kernel::types::EngineError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DomainKind {
    PlatformSubdomain,
    CustomApex,
    #[default]
    CustomSubdomain,
}

impl DomainKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlatformSubdomain => "PLATFORM_SUBDOMAIN",
            Self::CustomApex => "CUSTOM_APEX",
            Self::CustomSubdomain => "CUSTOM_SUBDOMAIN",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PLATFORM_SUBDOMAIN" => Ok(Self::PlatformSubdomain),
            "CUSTOM_APEX" => Ok(Self::CustomApex),
            "CUSTOM_SUBDOMAIN" => Ok(Self::CustomSubdomain),
            other => Err(EngineError::Permanent(format!("Invalid domain_kind '{other}'"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DomainVerificationStatus {
    #[default]
    Pending,
    Verified,
    Failed,
}

impl DomainVerificationStatus {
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
            other => Err(EngineError::Permanent(format!("Invalid verification_status '{other}'"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DomainSslStatus {
    #[default]
    Pending,
    Active,
    Failed,
}

impl DomainSslStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Active => "ACTIVE",
            Self::Failed => "FAILED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING" => Ok(Self::Pending),
            "ACTIVE" => Ok(Self::Active),
            "FAILED" => Ok(Self::Failed),
            other => Err(EngineError::Permanent(format!("Invalid ssl_status '{other}'"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StorefrontAccessMode {
    #[default]
    Public,
    LoginRequired,
    PricesHidden,
    TrafficBlocked,
}

impl StorefrontAccessMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "PUBLIC",
            Self::LoginRequired => "LOGIN_REQUIRED",
            Self::PricesHidden => "PRICES_HIDDEN",
            Self::TrafficBlocked => "TRAFFIC_BLOCKED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PUBLIC" => Ok(Self::Public),
            "LOGIN_REQUIRED" => Ok(Self::LoginRequired),
            "PRICES_HIDDEN" => Ok(Self::PricesHidden),
            "TRAFFIC_BLOCKED" => Ok(Self::TrafficBlocked),
            _ => Err(EngineError::Validation {
                code: "INVALID_POLICY_VALUE",
                message: format!("Unknown storefront_access_mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CustomerAccountScope {
    #[default]
    CompanyShared,
    StoreIsolated,
}

impl CustomerAccountScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CompanyShared => "COMPANY_SHARED",
            Self::StoreIsolated => "STORE_ISOLATED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "COMPANY_SHARED" => Ok(Self::CompanyShared),
            "STORE_ISOLATED" => Ok(Self::StoreIsolated),
            _ => Err(EngineError::Validation {
                code: "INVALID_POLICY_VALUE",
                message: format!("Unknown customer_account_scope '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignupMode {
    #[default]
    Open,
    ApprovalRequired,
    InviteOnly,
    Disabled,
}

impl SignupMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::ApprovalRequired => "APPROVAL_REQUIRED",
            Self::InviteOnly => "INVITE_ONLY",
            Self::Disabled => "DISABLED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "OPEN" => Ok(Self::Open),
            "APPROVAL_REQUIRED" => Ok(Self::ApprovalRequired),
            "INVITE_ONLY" => Ok(Self::InviteOnly),
            "DISABLED" => Ok(Self::Disabled),
            _ => Err(EngineError::Validation {
                code: "INVALID_POLICY_VALUE",
                message: format!("Unknown signup_mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckoutAccountMode {
    #[default]
    Optional,
    GuestOnly,
    AccountRequired,
}

impl CheckoutAccountMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Optional => "OPTIONAL",
            Self::GuestOnly => "GUEST_ONLY",
            Self::AccountRequired => "ACCOUNT_REQUIRED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "OPTIONAL" => Ok(Self::Optional),
            "GUEST_ONLY" => Ok(Self::GuestOnly),
            "ACCOUNT_REQUIRED" => Ok(Self::AccountRequired),
            _ => Err(EngineError::Validation {
                code: "INVALID_POLICY_VALUE",
                message: format!("Unknown checkout_account_mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CommerceMode {
    #[default]
    Standard,
    QuoteOnlyNoPrice,
    QuoteOnlyWithPrice,
    CatalogReadonly,
}

impl CommerceMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "STANDARD",
            Self::QuoteOnlyNoPrice => "QUOTE_ONLY_NO_PRICE",
            Self::QuoteOnlyWithPrice => "QUOTE_ONLY_WITH_PRICE",
            Self::CatalogReadonly => "CATALOG_READONLY",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "STANDARD" => Ok(Self::Standard),
            "QUOTE_ONLY_NO_PRICE" => Ok(Self::QuoteOnlyNoPrice),
            "QUOTE_ONLY_WITH_PRICE" => Ok(Self::QuoteOnlyWithPrice),
            "CATALOG_READONLY" => Ok(Self::CatalogReadonly),
            _ => Err(EngineError::Validation {
                code: "INVALID_POLICY_VALUE",
                message: format!("Unknown commerce_mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxCalculationStrategy {
    #[default]
    Vertical,
    Horizontal,
    ShipAddress,
}

impl TaxCalculationStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vertical => "VERTICAL",
            Self::Horizontal => "HORIZONTAL",
            Self::ShipAddress => "SHIP_ADDRESS",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "VERTICAL" => Ok(Self::Vertical),
            "HORIZONTAL" => Ok(Self::Horizontal),
            "SHIP_ADDRESS" => Ok(Self::ShipAddress),
            _ => Err(EngineError::Validation {
                code: "INVALID_POLICY_VALUE",
                message: format!("Unknown tax_calculation_strategy '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CookieBannerMode {
    Off,
    #[default]
    Essential,
    OptIn,
}

impl CookieBannerMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Essential => "ESSENTIAL",
            Self::OptIn => "OPT_IN",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "OFF" => Ok(Self::Off),
            "ESSENTIAL" => Ok(Self::Essential),
            "OPT_IN" => Ok(Self::OptIn),
            _ => Err(EngineError::Validation {
                code: "INVALID_POLICY_VALUE",
                message: format!("Unknown cookie_banner_mode '{raw}'"),
            }),
        }
    }
}
