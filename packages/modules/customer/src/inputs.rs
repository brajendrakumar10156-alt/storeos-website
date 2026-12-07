//! Request DTOs and filter structs for `storeos-customer`.

use crate::models::{
    AccountType, AddressKind, CompanyRole, ConsentPurpose, CustomerStatus, GstCategory,
    StoreCreditTxKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CompanyId, CurrencyCode, CustomerId, CustomerGroupId, ProductId, SalesChannelId, SellerId,
    UserId, VariantId,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateCustomerInput {
    pub email: Option<String>,
    pub phone: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company_name: Option<String>,
    #[serde(default)]
    pub account_type: AccountType,
    pub gstin: Option<String>,
    #[serde(default)]
    pub gst_category: GstCategory,
    pub pan_number: Option<String>,
    #[serde(default)]
    pub has_account: bool,
    #[serde(default)]
    pub email_verified: bool,
    #[serde(default)]
    pub phone_verified: bool,
    pub bound_sales_channel_id: Option<SalesChannelId>,
    pub preferred_locale: Option<String>,
    pub primary_company_id: Option<CompanyId>,
    pub rto_risk_score: Option<i64>,
    pub rto_risk_notes: Option<String>,
    pub internal_note: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    #[serde(default)]
    pub private_metadata: Map<String, Value>,
    pub double_opt_in_hash: Option<String>,
    #[serde(default)]
    pub addresses: Vec<UpsertAddressInput>,
}

/// Safe OAuth / checkout upsert input preserving non-supplied fields instead of wiping them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpsertCustomerInput {
    pub email: Option<String>,
    pub phone: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company_name: Option<String>,
    #[serde(default)]
    pub has_account: bool,
    pub bound_sales_channel_id: Option<SalesChannelId>,
    pub preferred_locale: Option<String>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateCustomerInput {
    pub customer_id: CustomerId,
    pub expected_version: i64,
    pub email: Option<Option<String>>,
    pub phone: Option<Option<String>>,
    pub first_name: Option<Option<String>>,
    pub last_name: Option<Option<String>>,
    pub company_name: Option<Option<String>>,
    pub account_type: Option<AccountType>,
    pub status: Option<CustomerStatus>,
    pub on_hold_until_ms: Option<Option<i64>>,
    pub gstin: Option<Option<String>>,
    pub gst_category: Option<GstCategory>,
    pub pan_number: Option<Option<String>>,
    pub email_verified: Option<bool>,
    pub phone_verified: Option<bool>,
    pub bound_sales_channel_id: Option<Option<SalesChannelId>>,
    pub preferred_locale: Option<String>,
    pub primary_company_id: Option<Option<CompanyId>>,
    pub loyalty_tier: Option<Option<String>>,
    pub loyalty_points_delta: Option<i64>,
    pub rto_risk_score: Option<i64>,
    pub rto_risk_notes: Option<Option<String>>,
    pub internal_note: Option<Option<String>>,
    pub metadata: Option<Map<String, Value>>,
    pub private_metadata: Option<Map<String, Value>>,
}

/// Storefront self-service profile update strictly excluding protected admin/risk/credit/group fields.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateSelfProfileInput {
    pub expected_version: i64,
    pub first_name: Option<Option<String>>,
    pub last_name: Option<Option<String>>,
    pub company_name: Option<Option<String>>,
    pub preferred_locale: Option<String>,
    pub gstin: Option<Option<String>>,
    pub gst_category: Option<GstCategory>,
    pub pan_number: Option<Option<String>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CustomerFilter {
    #[serde(default)]
    pub ids: Vec<CustomerId>,
    pub email_query: Option<String>,
    pub phone_query: Option<String>,
    pub seller_id: Option<SellerId>,
    pub group_id: Option<CustomerGroupId>,
    pub company_id: Option<CompanyId>,
    pub status: Option<CustomerStatus>,
    pub has_account: Option<bool>,
    pub q: Option<String>,
    #[serde(default)]
    pub with_deleted: bool,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpsertAddressInput {
    pub id: Option<storeos_kernel::types::CustomerAddressId>,
    pub expected_version: Option<i64>,
    pub label: Option<String>,
    #[serde(default)]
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
    pub postal_code: Option<String>,
    pub country_code: Option<String>,
    pub phone: Option<String>,
    /// Three-state flag: `Some(true)` promotes, `Some(false)` clears default, `None` leaves unchanged.
    pub is_default_shipping: Option<bool>,
    pub is_default_billing: Option<bool>,
    #[serde(default)]
    pub is_locked_snapshot: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateCustomerGroupInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub seller_id: Option<SellerId>,
    #[serde(default)]
    pub is_system_default: bool,
    #[serde(default = "default_true")]
    pub registration_active: bool,
    #[serde(default)]
    pub only_company_registration: bool,
    #[serde(default)]
    pub default_payment_terms_days: i64,
    pub tax_code: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateCustomerGroupInput {
    pub group_id: CustomerGroupId,
    pub expected_version: i64,
    pub name: Option<String>,
    pub description: Option<String>,
    pub registration_active: Option<bool>,
    pub only_company_registration: Option<bool>,
    pub default_payment_terms_days: Option<i64>,
    pub tax_code: Option<Option<String>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateCompanyInput {
    pub parent_company_id: Option<CompanyId>,
    pub name: String,
    pub gstin: Option<String>,
    #[serde(default)]
    pub gst_category: GstCategory,
    pub pan_number: Option<String>,
    #[serde(default)]
    pub tax_exempt: bool,
    pub tax_code: Option<String>,
    #[serde(default)]
    pub payment_terms_days: i64,
    #[serde(default)]
    pub credit_limit_minor: i64,
    #[serde(default)]
    pub overdue_threshold_minor: i64,
    pub approval_threshold_minor: Option<i64>,
    #[serde(default)]
    pub bypass_credit_check: bool,
    pub sales_rep_user_id: Option<UserId>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateCompanyInput {
    pub company_id: CompanyId,
    pub expected_version: i64,
    pub parent_company_id: Option<Option<CompanyId>>,
    pub name: Option<String>,
    pub gstin: Option<Option<String>>,
    pub gst_category: Option<GstCategory>,
    pub pan_number: Option<Option<String>>,
    pub tax_exempt: Option<bool>,
    pub tax_code: Option<Option<String>>,
    pub payment_terms_days: Option<i64>,
    pub credit_limit_minor: Option<i64>,
    pub overdue_threshold_minor: Option<i64>,
    pub overdue_balance_minor: Option<i64>,
    pub approval_threshold_minor: Option<Option<i64>>,
    pub bypass_credit_check: Option<bool>,
    pub status: Option<CustomerStatus>,
    pub sales_rep_user_id: Option<Option<UserId>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddCompanyMemberInput {
    pub company_id: CompanyId,
    pub customer_id: CustomerId,
    pub role: CompanyRole,
    pub single_order_limit_minor: Option<i64>,
    #[serde(default = "default_true")]
    pub is_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthorizeB2bCreditInput {
    pub company_id: CompanyId,
    pub customer_id: CustomerId,
    pub amount_minor: i64,
    pub reference_id: Option<String>,
    #[serde(default)]
    pub controller_override: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepayB2bCreditInput {
    pub company_id: CompanyId,
    pub expected_version: i64,
    pub amount_minor: i64,
    pub reference_id: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdjustStoreCreditInput {
    pub customer_id: CustomerId,
    pub currency_code: CurrencyCode,
    pub tx_kind: StoreCreditTxKind,
    pub amount_minor: i64,
    pub reference_id: Option<String>,
    pub reason: String,
    pub expires_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordConsentInput {
    pub customer_id: CustomerId,
    pub purpose: ConsentPurpose,
    pub granted: bool,
    pub policy_version: String,
    pub policy_snapshot_hash: String,
    pub raw_ip: Option<String>,
    pub user_agent_summary: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddCustomerNoteInput {
    pub customer_id: CustomerId,
    pub is_public: bool,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WishlistItemInput {
    pub customer_id: CustomerId,
    pub product_id: ProductId,
    pub variant_id: Option<VariantId>,
}

const fn default_true() -> bool {
    true
}
