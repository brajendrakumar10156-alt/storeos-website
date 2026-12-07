//! StoreOS V2 Unified Promotion, Campaign Budget, Composable Rule AST, Bundles,
//! Tier Slabs, India GST Sec 15(3), Payment Offer Quotes & Checkout Strategy Engine.

#![forbid(unsafe_code)]

pub mod catalog_materializer;
pub mod code_batch_ops;
pub mod crud_campaigns;
pub mod crud_promotions;
pub mod crud_promotions_sql;
pub mod decoders;
pub mod decoders_rules;
pub mod engine_bundles;
pub mod engine_calc;
pub mod engine_calc_fx_budget;
pub mod engine_calc_helpers;
pub mod engine_calc_special;
pub mod engine_calc_targeting;
pub mod engine_gst_split;
pub mod engine_rules;
pub mod engine_rules_pred;
pub mod engine_slabs;
pub mod engine_strategy;
pub mod errors;
pub mod crud_management_ops;
pub mod crud_queries;
pub mod export_xlsx;
pub mod migrations;
pub mod migrations_secondary;
pub mod models;
pub mod models_enums;
pub mod models_eval;
pub mod models_inputs;
pub mod models_requests;
pub mod models_rules;
pub mod payment_quote_ops;
pub mod redemption_ops;
pub mod redemption_ops_claim;
pub mod redemption_ops_claim_sql;
pub mod redemption_ops_rev;
pub mod repository;
pub mod repository_codes;
pub mod repository_hydrate;
pub mod repository_quotes;
pub mod service;
pub mod validators;

pub use errors::PromotionModuleError;
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::*;
pub use models_eval::*;
pub use models_inputs::*;
pub use models_rules::*;
pub use repository::PromotionRepository;
pub use repository_codes::CodeRepository;
pub use repository_quotes::QuoteRepository;

#[cfg(test)]
pub(crate) mod test_sqlite;
#[cfg(test)]
mod tests_bundles_slabs;
#[cfg(test)]
mod tests_cross_module_e2e;
#[cfg(test)]
mod tests_e2e_split_order;
#[cfg(test)]
mod tests_gst_marketplace;
#[cfg(test)]
mod tests_lanes_calc;
#[cfg(test)]
mod tests_payment_security_occ;
#[cfg(test)]
mod tests_quotes_occ;
#[cfg(test)]
mod tests_redemption_quotes_occ;
#[cfg(test)]
mod tests_review_calc_edge;
#[cfg(test)]
mod tests_review_crud_parity;
#[cfg(test)]
mod tests_review_d1_claims;
#[cfg(test)]
mod tests_review_security_crud;
#[cfg(test)]
mod tests_rules_ast;
