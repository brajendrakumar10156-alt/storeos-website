//! StoreOS V2 SaaS Platform Billing, Dynamic Versioned Plans, Quotas, Overages,
//! RBI 24h Pre-Debit e-Mandates, GST `998314` & `194-O` Partner Payouts
//! (`packages/modules/platform_billing`).

#![forbid(unsafe_code)]

pub mod decoders;
pub mod decoders_ledger;
pub mod decoders_plans;
pub mod engine_analytics;
pub mod engine_fees_tds;
pub mod engine_quotas;
pub mod engine_tax_invoice;
pub mod inputs;
pub mod migrations;
pub mod migrations_ledger;
pub mod models;
pub mod models_enums;
pub mod models_enums_ledger;
pub mod models_ledger;
pub mod models_ops;
pub mod repository;
pub mod repository_coupons;
pub mod repository_cycles;
pub mod repository_events;
pub mod repository_ledger;
pub mod repository_mandates;
pub mod repository_payouts;
pub mod repository_subs;
pub mod repository_wallets;
pub mod service;
pub mod service_analytics;
pub mod service_controls;
pub mod service_credit_notes;
pub mod service_facade_ledger;
pub mod service_fees;
pub mod service_helpers;
pub mod service_lifecycle;
pub mod service_lifecycle_confirm;
pub mod service_lifecycle_init;
pub mod service_lifecycle_ops;
pub mod service_lifecycle_switches;
pub mod service_mandates;
pub mod service_outcomes;
pub mod service_payouts;
pub mod service_plans;
pub mod service_quotas;
pub mod service_sweep;
pub mod service_sweep_renewals;
pub mod service_wallet;
pub mod validators;
pub mod validators_parties;
pub mod webhooks;

pub use engine_analytics::*;
pub use engine_fees_tds::*;
pub use engine_quotas::*;
pub use engine_tax_invoice::*;
pub use inputs::*;
pub use migrations::{apply_migrations, CORE_DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use migrations_ledger::LEDGER_DDL_STATEMENTS;
pub use models::*;
pub use models_ledger::*;
pub use models_ops::*;
pub use repository::PlatformBillingRepository;
pub use repository_coupons::PlatformCouponRepository;
pub use repository_cycles::PlatformCycleRepository;
pub use repository_events::PlatformEventRepository;
pub use repository_ledger::PlatformLedgerRepository;
pub use repository_mandates::PlatformMandateRepository;
pub use repository_payouts::PlatformPayoutRepository;
pub use repository_subs::PlatformSubscriptionRepository;
pub use repository_wallets::PlatformWalletRepository;
pub use service::PlatformBillingService;
pub use validators::{
    validate_coupon_input, validate_cycle_transition, validate_fee_rule_input,
    validate_gst_rate_bps, validate_ldc_fy, validate_mandate_transition, validate_opt_pan,
    validate_payout_transition, validate_plan_input, validate_rbi_policy_bounds,
    validate_subscription_transition, validate_tax_party_fields,
};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_engine_repo;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_gmv_fees_tds_payouts;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_gst_credit_notes_fx;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_mandates_rbi_dunning;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_plans_coupons_snapshots;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_quotas_wallet_metering;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_rbac_webhooks_race;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_tenant_lifecycle;
