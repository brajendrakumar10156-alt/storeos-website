//! `storeos-store`: Multi-tenant Store, Legal Company, Multi-Domain Routing, Access Gate,
//! Brand/SEO, Redirects, Fiscal Document Sequences & Edge Bootstrap (`packages/modules/store`).

#![forbid(unsafe_code)]

pub mod access_gate_service;
pub mod bootstrap_service;
pub mod brand_models;
pub mod brand_repository;
pub mod brand_service;
pub mod company_models;
pub mod company_repository;
pub mod company_service;
pub mod domain_models;
pub mod domain_repository;
pub mod domain_service;
pub mod domain_verify;
pub mod lifecycle_service;
pub mod migrations;
pub mod migrations_v2;
pub mod models;
pub mod policy_enums;
pub mod policy_service;
pub mod provisioning_service;
pub mod redirect_service;
pub mod repository;
pub mod route_resolver;
pub mod sequence_service;
pub mod service;
pub mod service_ops;
pub mod store_validators;

pub use access_gate_service::{
    evaluate_edge_access_gate, hash_gate_password, issue_gate_unlock_token, validate_cidr_allowlist,
    verify_gate_password, verify_gate_unlock_token, EdgeAccessDecision,
};
pub use bootstrap_service::StorefrontBootstrapService;
pub use brand_models::{RobotsTxtMode, StoreBrandProfileDto, UpsertStoreBrandProfileInput};
pub use brand_service::StoreBrandService;
pub use company_models::{
    CreateStoreCompanyInput, StoreCompanyDto, StoreCompanyPublicSummary, UpdateStoreCompanyInput,
};
pub use company_service::StoreCompanyService;
pub use domain_models::{
    AddStoreDomainInput, CheckoutAccountMode, CommerceMode, CookieBannerMode,
    CustomerAccountScope, DomainKind, DomainSslStatus, DomainVerificationStatus,
    HreflangAlternateDto, SignupMode, StoreDomainDto, StoreFullDto, StorePolicyDto,
    StorePublicRouteDomainDto, StoreRouteContextDto, StorefrontAccessMode, StorefrontBootstrapDto,
    TaxCalculationStrategy, UpdateStoreDomainRoutingInput, UpsertStorePolicyInput,
};
pub use domain_repository::StoreDomainRepository;
pub use domain_service::StoreDomainService;
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    CreateStoreInput, ListStoresFilter, SlugAvailabilityDto, SlugAvailabilityReason,
    StoreCurrencyDto, StoreCurrencyInput, StoreDto, StoreLocaleDto, StoreLocaleInput, StoreMode,
    StoreOperationalStatus, StoreVersionInput, UnitSystem, UpdateStoreClosureInput,
    UpdateStoreInput, UpdateStoreOperationalStatusInput, UpdateStoreSubscriptionInput, WeightUnit,
};
pub use policy_service::StorePolicyService;
pub use provisioning_service::{
    AccessibleStoreSwitchDto, ProvisionedStoreBundle, StoreOnboardingService,
};
pub use redirect_service::{
    CreateStoreRedirectInput, RedirectMatchMode, ResolvedRewriteDto, StoreRedirectDto,
    StoreRedirectService,
};
pub use route_resolver::EdgeRouteResolveInput;
pub use sequence_service::{
    compute_fiscal_year_label, FiscalResetPolicy, SequenceDocType, SequenceMode, StoreSequenceDto,
    StoreSequenceService, UpsertStoreSequenceInput,
};
pub use service::StoreService;

#[cfg(test)]
mod test_sqlite;
#[cfg(test)]
mod tests_company_seq_brand;
#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_edge_routing;
#[cfg(test)]
mod tests_multistore;
#[cfg(test)]
mod tests_multistore_v2;
