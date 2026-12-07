//! StoreOS V2 Gift Card Financial Liability Engine (`storeos-gift-card`).

#![forbid(unsafe_code)]

pub mod crypto_codes;
pub mod decoders;
pub mod errors;
pub mod inputs;
pub mod migrations;
pub mod models;
pub mod models_ops;
pub mod repository;
pub mod service;
pub mod service_auth_quote;
pub mod service_batches_delivery;
pub mod service_claim_void;
pub mod service_holds;
pub mod service_issuance;
pub mod service_lifecycle;
pub mod service_policies_designs;
pub mod service_wallet;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_gift_card_edge_occ;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_gift_card_holds_refunds_batches;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_gift_card_security_gst;

pub use inputs::*;
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::*;
pub use models_ops::*;
pub use service::GiftCardService;
