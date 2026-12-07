//! StoreOS V2 Multi-Tier Engagement Loyalty & FIFO Point-Lots Engine (`storeos-loyalty`).
#![forbid(unsafe_code)]

pub mod decoders;
pub mod engine_earn_tiers;
pub mod errors;
pub mod inputs;
pub mod migrations;
pub mod models;
pub mod models_ops;
pub mod repository;
pub mod repository_ops;
pub mod service;
pub mod service_accounts;
pub mod service_clawbacks;
pub mod service_events_expiry;
pub mod service_holds_burn;
pub mod service_holds_capture;
pub mod service_merge;
pub mod service_programs;
pub mod service_rewards;
pub mod service_views;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_loyalty_clawback_merge;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_loyalty_holds_rewards;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_loyalty_tiers_fifo;

pub use inputs::*;
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::*;
pub use models_ops::*;
pub use service::LoyaltyService;
