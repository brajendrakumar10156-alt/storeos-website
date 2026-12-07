//! StoreOS V2 Region module (`storeos-region`):
//! Regions, 250 ISO-3166 countries ordered `IN -> BD -> NP -> PK -> South Asia/GCC -> International`,
//! India 38 GST states + Bangladesh/Nepal/Pakistan subdivisions, and payment provider links.

pub mod countries_catalog;
pub mod crud_service;
pub mod lifecycle_and_links;
pub mod migrations;
pub mod models;
pub mod repository;
pub mod service;
pub mod subdivisions;
pub mod validators;

#[cfg(test)]
mod tests;

pub use countries_catalog::{find_country_seed, CountrySeed, COUNTRY_CATALOG};
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    CountryDto, CountryFilter, CountryPriorityTier, CreateRegionInput, RegionDto, RegionFilter,
    RegionPaymentProviderLinkDto, RegionSelector, SeedPriorityRegionsOutcome,
    SyncRegionPaymentProvidersInput, SyncRegionPaymentProvidersOutcome, UpdateRegionInput,
    UpsertRegionInput,
};
pub use service::RegionService;
pub use subdivisions::{
    extract_pan_from_gstin, list_subdivisions_for_country, lookup_india_state,
    normalize_opt_gst_state_code_with_foreign, validate_gstin_15_mod36, CountrySubdivision,
    IndiaStateInfo, BANGLADESH_DIVISIONS, INDIA_STATES, NEPAL_PROVINCES, PAKISTAN_PROVINCES,
};
