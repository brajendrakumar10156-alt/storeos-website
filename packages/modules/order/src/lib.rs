//! Multi-seller Order Management, Drafts, Versioned Edits, Returns/QC, Claims, Exchanges,
//! B2B PO Controls & India Anti-RTO Order Shield (`storeos-order`).

#![forbid(unsafe_code)]

pub mod decoders;
pub mod decoders_ops;
pub mod engine_changes;
pub mod engine_fsm;
pub mod engine_totals;
pub mod engine_totals_credit;
pub mod errors;
pub mod inputs;
pub mod inputs_tracking;
pub mod migrations;
pub mod migrations_ops;
pub mod migrations_v2;
pub mod models;
pub mod models_ops;
pub mod models_summary;
pub mod repository;
pub mod repository_ops;
pub mod repository_queries;
pub mod repository_rma;
pub mod service;
pub mod service_changes;
pub mod service_changes_ops;
pub mod service_claims;
pub mod service_drafts;
pub mod service_drafts_map;
pub mod service_exchanges;
pub mod service_fulfillment_sync;
pub mod service_ledger_sql;
pub mod service_ledger_sql_ext;
pub mod service_lifecycle;
pub mod service_ops;
pub mod service_placement;
pub mod service_placement_commit;
pub mod service_placement_map;
pub mod service_policies_ops;
pub mod service_returns;
pub mod service_returns_qc;
pub mod service_shared;
pub mod service_tracking_claims;
pub mod service_tracking_sync;
pub mod service_transfers_queries;
pub mod validators;
pub mod validators_policy;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_fixtures;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_edits_versions;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_mixed_tender_refunds;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_multiseller_b2b_disputes;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_placement_fsm;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_cross_module_e2e;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_returns_qc_claims;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_security_policies;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_tracking_e2e_sync;

pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use service::OrderModuleService;
