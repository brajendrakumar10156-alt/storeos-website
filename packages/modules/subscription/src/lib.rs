//! StoreOS V2 Recurring Subscriptions, e-Mandate Vault, RBI Pre-Debit & Proration Engine
//! (`packages/modules/subscription`).

#![forbid(unsafe_code)]

pub mod decoders;
pub mod decoders_cycles;
pub mod engine_schedule;
pub mod engine_tax_invoice;
pub mod inputs;
pub mod migrations;
pub mod models;
pub mod models_enums;
pub mod models_ops;
pub mod repository;
pub mod repository_cycles;
pub mod service;
pub mod service_billing_outcomes;
pub mod service_billing_sweep;
pub mod service_billing_sweep_renewals;
pub mod service_helpers;
pub mod service_lifecycle;
pub mod service_lifecycle_actions;
pub mod service_lifecycle_confirm;
pub mod service_lifecycle_init_artifacts;
pub mod service_lifecycle_proration;
pub mod service_lifecycle_switches;
pub mod service_mandates;
pub mod service_plans;
pub mod validators;
pub mod webhooks;

pub use engine_schedule::{
    build_12_month_heatmap, count_due_cycles_capped, resolve_next_billing_window,
};
pub use engine_tax_invoice::{
    compute_subscription_bill, compute_synthetic_charge_bill, format_subscription_invoice_number,
    ComputedSubscriptionBill,
};
pub use inputs::*;
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::*;
pub use models_ops::*;
pub use service::SubscriptionService;
pub use validators::{
    validate_cycle_transition, validate_gst_rate_bps, validate_mandate_transition,
    validate_plan_commercials, validate_rbi_policy_bounds, validate_subscription_transition,
};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_engine_repo;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_lifecycle_proration;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_plans_mandates;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_rbi_mandate_dunning;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_security_webhooks_race;
