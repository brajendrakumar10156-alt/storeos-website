//! Core enums, Customer, Address, Group, Consent, Note, History & GDPR DTOs for `storeos-customer`.

pub use crate::models_b2b::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CompanyId, CustomerAddressId, CustomerConsentId, CustomerGroupId, CustomerId, CustomerNoteId,
    EngineError, ProductId, SalesChannelId, SellerId, ShopId, VariantId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountType {
    #[default]
    Individual,
    Business,
}

impl AccountType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Individual => "INDIVIDUAL",
            Self::Business => "BUSINESS",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INDIVIDUAL" => Ok(Self::Individual),
            "BUSINESS" => Ok(Self::Business),
            other => Err(EngineError::Validation {
                code: "INVALID_ACCOUNT_TYPE",
                message: format!("Unknown account type '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CustomerStatus {
    #[default]
    Active,
    Frozen,
    OnHold,
    Disabled,
    Redacted,
}

impl CustomerStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Frozen => "FROZEN",
            Self::OnHold => "ON_HOLD",
            Self::Disabled => "DISABLED",
            Self::Redacted => "REDACTED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ACTIVE" => Ok(Self::Active),
            "FROZEN" => Ok(Self::Frozen),
            "ON_HOLD" => Ok(Self::OnHold),
            "DISABLED" => Ok(Self::Disabled),
            "REDACTED" => Ok(Self::Redacted),
            other => Err(EngineError::Validation {
                code: "INVALID_CUSTOMER_STATUS",
                message: format!("Unknown customer status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GstCategory {
    #[default]
    Unregistered,
    RegisteredRegular,
    Composition,
    Sez,
    Overseas,
    DeemedExport,
    UinHolders,
}

impl GstCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unregistered => "UNREGISTERED",
            Self::RegisteredRegular => "REGISTERED_REGULAR",
            Self::Composition => "COMPOSITION",
            Self::Sez => "SEZ",
            Self::Overseas => "OVERSEAS",
            Self::DeemedExport => "DEEMED_EXPORT",
            Self::UinHolders => "UIN_HOLDERS",
        }
    }

    pub const fn requires_gstin(self) -> bool {
        matches!(
            self,
            Self::RegisteredRegular
                | Self::Composition
                | Self::Sez
                | Self::DeemedExport
                | Self::UinHolders
        )
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "UNREGISTERED" => Ok(Self::Unregistered),
            "REGISTERED_REGULAR" => Ok(Self::RegisteredRegular),
            "COMPOSITION" => Ok(Self::Composition),
            "SEZ" => Ok(Self::Sez),
            "OVERSEAS" => Ok(Self::Overseas),
            "DEEMED_EXPORT" => Ok(Self::DeemedExport),
            "UIN_HOLDERS" => Ok(Self::UinHolders),
            other => Err(EngineError::Validation {
                code: "INVALID_GST_CATEGORY",
                message: format!("Unknown GST category '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AddressKind {
    #[default]
    IndiaCourier,
    International,
}

impl AddressKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IndiaCourier => "INDIA_COURIER",
            Self::International => "INTERNATIONAL",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INDIA_COURIER" => Ok(Self::IndiaCourier),
            "INTERNATIONAL" => Ok(Self::International),
            other => Err(EngineError::Validation {
                code: "INVALID_ADDRESS_KIND",
                message: format!("Unknown address kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConsentPurpose {
    MarketingEmail,
    MarketingWhatsapp,
    Analytics,
    Terms,
    KycData,
}

impl ConsentPurpose {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MarketingEmail => "MARKETING_EMAIL",
            Self::MarketingWhatsapp => "MARKETING_WHATSAPP",
            Self::Analytics => "ANALYTICS",
            Self::Terms => "TERMS",
            Self::KycData => "KYC_DATA",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MARKETING_EMAIL" => Ok(Self::MarketingEmail),
            "MARKETING_WHATSAPP" => Ok(Self::MarketingWhatsapp),
            "ANALYTICS" => Ok(Self::Analytics),
            "TERMS" => Ok(Self::Terms),
            "KYC_DATA" => Ok(Self::KycData),
            other => Err(EngineError::Validation {
                code: "INVALID_CONSENT_PURPOSE",
                message: format!("Unknown DPDP consent purpose '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomerDto {
    pub id: CustomerId,
    pub shop_id: ShopId,
    pub customer_number: Option<String>,
    pub account_type: AccountType,
    pub status: CustomerStatus,
    pub on_hold_until_ms: Option<i64>,
    pub email: Option<String>,
    pub email_masked: Option<String>,
    pub email_verified: bool,
    pub phone: Option<String>,
    pub phone_masked: Option<String>,
    pub phone_verified: bool,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company_name: Option<String>,
    pub gstin: Option<String>,
    pub gstin_masked: Option<String>,
    pub gst_category: GstCategory,
    pub pan_number: Option<String>,
    pub has_account: bool,
    pub bound_sales_channel_id: Option<SalesChannelId>,
    pub preferred_locale: String,
    pub primary_company_id: Option<CompanyId>,
    pub order_count: i64,
    pub order_total_minor: i64,
    pub last_order_at_ms: Option<i64>,
    pub loyalty_tier: Option<String>,
    pub loyalty_points: i64,
    pub rto_risk_score: Option<i64>,
    pub rto_risk_notes: Option<String>,
    pub internal_note: Option<String>,
    pub created_by: Option<String>,
    pub metadata: Map<String, Value>,
    pub private_metadata: Option<Map<String, Value>>,
    pub double_opt_in_confirmed_at_ms: Option<i64>,
    pub erased_at_ms: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomerAddressDto {
    pub id: CustomerAddressId,
    pub shop_id: ShopId,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub label: Option<String>,
    pub address_kind: AddressKind,
    pub recipient_name: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company: Option<String>,
    pub house: Option<String>,
    pub street: Option<String>,
    pub landmark: Option<String>,
    pub line_1: String,
    pub line_2: Option<String>,
    pub city: Option<String>,
    pub province: Option<String>,
    pub gst_state_code: Option<String>,
    pub postal_code: Option<String>,
    pub country_code: String,
    pub courier_line: String,
    pub is_vague_landmark: bool,
    pub cod_eligible_hint: bool,
    pub phone: Option<String>,
    pub phone_masked: Option<String>,
    pub is_default_shipping: bool,
    pub is_default_billing: bool,
    pub is_locked_snapshot: bool,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomerGroupDto {
    pub id: CustomerGroupId,
    pub shop_id: ShopId,
    pub name: String,
    pub description: String,
    pub seller_id: Option<SellerId>,
    pub is_system_default: bool,
    pub registration_active: bool,
    pub only_company_registration: bool,
    pub default_payment_terms_days: i64,
    pub tax_code: Option<String>,
    pub created_by: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConsentRecordDto {
    pub id: CustomerConsentId,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub purpose: ConsentPurpose,
    pub granted: bool,
    pub policy_version: String,
    pub policy_snapshot_hash: String,
    pub ip_hash: Option<String>,
    pub user_agent_summary: Option<String>,
    pub recorded_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomerNoteDto {
    pub id: CustomerNoteId,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub author_label: String,
    pub is_public: bool,
    pub content: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomerHistoryEntryDto {
    pub id: String,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub event_type: String,
    pub actor_label: String,
    pub data: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomerWishlistItemDto {
    pub id: String,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub product_id: ProductId,
    pub variant_id: Option<VariantId>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GdprExportBundleDto {
    pub exported_at_ms: i64,
    pub customer: CustomerDto,
    pub addresses: Vec<CustomerAddressDto>,
    pub groups: Vec<CustomerGroupDto>,
    pub consents: Vec<ConsentRecordDto>,
    pub notes: Vec<CustomerNoteDto>,
    pub store_credits: Vec<StoreCreditAccountDto>,
}
