//! StoreOS V2 Hyperlocal Live GPS Tracking, Fleet Dispatch, Edge Hub Coalescer,
//! LZ4 Trail Archiver & Masked Telephony Relay.
#![forbid(unsafe_code)]

pub mod anti_spoof;
pub mod decoders;
pub mod decoders_tasks;
pub mod errors;
pub mod eta_engine;
pub mod geo_e7;
pub mod hub_coalescer;
pub mod hub_controller;
#[cfg(all(target_arch = "wasm32", feature = "cf-worker"))]
pub mod hub_do_worker;
pub mod migrations;
pub mod models_fleet;
pub mod models_telemetry;
pub mod phone_relay;
pub mod privacy_redactor;
pub mod repository_fleet;
pub mod repository_tasks;
pub mod route_optimizer;
pub mod service_dispatch;
pub mod service_dispatch_ops;
pub mod service_fleet;
pub mod service_telemetry;
pub mod trail_archiver;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_fleet_dispatch;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_geo_antispoof;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_hub_privacy;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_pod_cod;
