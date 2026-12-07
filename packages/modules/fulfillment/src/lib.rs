//! StoreOS V2 Omnichannel Fulfillment, Zones, Volumetric Packaging, Pick-Pack-Ship FSM,
//! Multi-Carrier India Logistics, NDR, COD Remittance, e-Waybill & Dispatch Labels.
#![forbid(unsafe_code)]

pub mod decoders;
pub mod decoders_ops;
pub mod decoders_tracking_v2;
pub mod engine_cod_rto;
pub mod engine_fsm;
pub mod engine_packaging;
pub mod engine_parcel_rollup;
pub mod engine_rules;
pub mod engine_splitter;
pub mod errors;
pub mod exports;
pub mod migrations;
pub mod migrations_secondary;
pub mod migrations_v2;
pub mod models;
pub mod models_inputs;
pub mod models_logistics;
pub mod models_tracking_v2;
pub mod provider_traits;
pub mod providers_builtin;
pub mod repository;
pub mod repository_ops;
pub mod repository_tracking_v2;
pub mod service_anomalies;
pub mod service_anomalies_disputes;
pub mod service_fulfillments;
pub mod service_fulfillments_transitions;
pub mod service_india_ops;
pub mod service_india_ops_ndr;
pub mod service_options;
pub mod service_quoting;
pub mod service_warehouse_ops;
pub mod service_zones;
pub mod tracking_links;
pub mod validators;
pub mod webhooks;
pub mod webhooks_ingest;
pub mod webhooks_ingest_stmts;
pub mod webhooks_providers;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_india_security;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_m3_hardening;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_m3_hardening_extra;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_m3_multiparcels;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_m3_seller_isolation;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_marketplace_parity;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_quoting;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_tracking_hardening;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_warehouse_fsm;
