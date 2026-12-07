//! StoreOS V2 Customer, B2B Company & DPDP Privacy Engine (`storeos-customer`):
//! Envelope PII sealing + keyed HMAC blind indexes, Unified India Courier & ISO Address Book
//! with immutability & 3-state default auto-promotion, Atomic Guest-to-Customer Merge,
//! Marketplace-Scoped CustomerGroups, B2B Hierarchy/Credit Limits/GSTIN-PAN Validation,
//! Double-Entry Store Credit, DPDP Consent Ledger, GDPR Export/Erasure, and CSV/XLSX Exports.

#![forbid(unsafe_code)]

pub mod address_sql;
pub mod addresses_service;
pub mod companies_service;
pub mod company_credit_service;
pub mod credit_gdpr_service;
pub mod customer_merge;
pub mod customer_mutations;
pub mod customers_service;
pub mod decoders;
pub mod exports;
pub mod groups_service;
pub mod inputs;
pub mod migrations;
pub mod models;
pub mod models_b2b;
pub mod notes_consents_service;
pub mod pii_crypto;
pub mod repository;
pub mod repository_b2b;
pub mod service;
pub mod service_b2b_gdpr;
pub mod store_credit_ops;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_b2b_credit_dpdp;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_customers_addresses;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_security_rbac;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_store_credit_dpdp;

pub use exports::{export_customers_csv, export_customers_xlsx};
pub use inputs::{
    AddCompanyMemberInput, AddCustomerNoteInput, AdjustStoreCreditInput, AuthorizeB2bCreditInput,
    CreateCompanyInput, CreateCustomerGroupInput, CreateCustomerInput, CustomerFilter,
    RecordConsentInput, RepayB2bCreditInput, UpdateCompanyInput, UpdateCustomerGroupInput,
    UpdateCustomerInput, UpdateSelfProfileInput, UpsertAddressInput, UpsertCustomerInput,
    WishlistItemInput,
};
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    AccountType, AddressKind, CompanyCreditLedgerDto, CompanyDto, CompanyMemberDto, CompanyRole,
    ConsentPurpose, ConsentRecordDto, CreditCheckOutcome, CreditTxKind, CustomerAddressDto,
    CustomerDto, CustomerGroupDto, CustomerHistoryEntryDto, CustomerNoteDto, CustomerStatus,
    CustomerWishlistItemDto, GdprExportBundleDto, GstCategory, StoreCreditAccountDto,
    StoreCreditTxDto, StoreCreditTxKind,
};
pub use pii_crypto::CustomerPiiKeys;
pub use service::CustomerService;
pub use validators::{validate_gstin_with_category_and_pan, validate_pan_10};
