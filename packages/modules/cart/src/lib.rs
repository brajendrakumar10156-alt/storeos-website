//! StoreOS V2 Omnichannel Cart, Exact Decimal Totals, Context Hashing,
//! Multi-Seller Split Checkout Readiness, Recovery, and 1-Click Reorder (`packages/modules/cart`).
#![forbid(unsafe_code)]

pub mod decoders;
pub mod decoders_ops;
pub mod engine_context_hash;
pub mod engine_splits;
pub mod engine_totals;
pub mod engine_totals_cart;
pub mod errors;
pub mod inputs;
pub mod migrations;
pub mod models;
pub mod models_ops;
pub mod repository;
pub mod repository_ops;
pub mod service;
pub mod service_adjustments;
pub mod service_crud;
pub mod service_lines;
pub mod service_merge;
pub mod service_orchestration;
pub mod service_recovery;
pub mod service_reorder;
pub mod service_shipping_credits;
pub mod service_sweep_quote;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_lifecycle_merge;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_multiseller;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_recovery_reorder;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_totals_security;

pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use service::CartModuleService;
