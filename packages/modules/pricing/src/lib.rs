//! StoreOS V2 Multi-Currency Precision Pricing Engine (`storeos-pricing`):
//! PriceSets, Dynamic PriceLists (`Sale`/`Override`/`B2bAgreement`/`VolumeBundle`),
//! Compound PriceRules & Agreements, Exact `rust_decimal` 0/2/3/4 Formulas, Charm Endings,
//! Cost-Margin Floors, EU Omnibus 30d History, Tax-Inclusive Zone Math, HMAC Quote Sealing,
//! and RBAC-Redacted Excel Price Sheets.

#![forbid(unsafe_code)]

pub mod calculator;
pub mod calculator_support;
pub mod decoders;
pub mod exports;
pub mod inputs;
pub mod migrations;
pub mod models;
pub mod models_quote;
pub mod precision;
pub mod preferences_service;
pub mod price_lists_service;
pub mod price_row_sql;
pub mod price_sets_service;
pub mod repository;
pub mod repository_lists;
pub mod rule_eval;
pub mod service;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_b2b_omnibus_tiers;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_precision_rules;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_security_rbac;

pub use exports::export_price_sheet_xlsx;
pub use inputs::{
    CreatePriceListInput, CreatePriceListRuleInput, CreatePriceSetInput, PriceSetFilter,
    PricingEvaluationContext, UpdatePriceListInput, UpsertCurrencyPricingRuleInput,
    UpsertPriceInput, UpsertPricePreferenceInput, UpsertPriceRuleInput,
};
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    CalculatedPriceDto, CurrencyPricingRuleDto, FormulaMode, HydratedPriceSetDto,
    InheritanceStopLevel, PriceDto, PriceHistoryEntryDto, PriceListDto, PriceListRuleDto,
    PriceListStatus, PriceListType, PricePreferenceDto, PriceRuleDto, PriceRuleOperator,
    PriceSetDto, ResolvedPriceComponent, RulePrecedenceMode,
};
pub use precision::{
    apply_charm_ending_universal, apply_formula_pipeline, parse_major_decimal_strict,
    seal_calculated_price_hmac, strip_and_reapply_tax_inclusive, suggest_cod_selling_price,
    verify_price_quote_hmac,
};
pub use service::PricingService;
