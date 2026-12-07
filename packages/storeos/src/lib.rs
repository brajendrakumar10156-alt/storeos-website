//! StoreOS V2 Unified Orchestrator, Gateway Pipeline & 4-Pillar Runtime (`packages/storeos`).
#![forbid(unsafe_code)]

pub mod adapters;
pub mod crons;
pub mod features;
pub mod gateway;
pub mod migrations_orchestrator;
pub mod migrations_runner;
pub mod routes;
pub mod runtime;
pub mod sagas;
pub mod state;
#[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
pub mod worker_entry;

/// Composes all modular Axum routers enabled by compile-time feature flags.
#[cfg(all(test, feature = "runtime-native", not(target_arch = "wasm32")))]
mod tests_phase1_admin_store;
#[cfg(all(test, feature = "runtime-native", not(target_arch = "wasm32")))]
mod tests_phase1_auth;
#[cfg(all(test, feature = "runtime-native", not(target_arch = "wasm32")))]
mod tests_phase1_helpers;
#[cfg(all(test, feature = "runtime-native", feature = "surface-commerce", not(target_arch = "wasm32")))]
mod tests_phase1_catalog_inventory;
#[cfg(all(test, feature = "runtime-native", feature = "surface-commerce", not(target_arch = "wasm32")))]
mod tests_phase1_storefront;

pub fn build_app_router() -> axum::Router<AppState> {
    let router = axum::Router::new()
        .merge(routes::public_auth::public_auth_router())
        .merge(routes::auth_extra::auth_extra_router())
        .merge(routes::auth_recovery::auth_recovery_router())
        .merge(routes::admin_ops::admin_ops_router())
        .merge(routes::admin_store::admin_store_router())
        .merge(routes::platform::platform_router())
        .merge(routes::webhooks::webhooks_router());

    #[cfg(feature = "surface-commerce")]
    let router = router
        .merge(routes::storefront::storefront_router())
        .merge(routes::storefront_catalog::storefront_catalog_router())
        .merge(routes::storefront_cart_ops::storefront_cart_ops_router())
        .merge(routes::storefront_orders_subs::storefront_orders_subs_router())
        .merge(routes::admin_core::admin_core_router())
        .merge(routes::admin_catalog::admin_catalog_router())
        .merge(routes::admin_catalog_pim::admin_catalog_pim_router())
        .merge(routes::admin_channel_geo::admin_channel_geo_router())
        .merge(routes::admin_inventory::admin_inventory_router())
        .merge(routes::admin_stock_locations::admin_stock_locations_router())
        .merge(routes::vendor_rider::vendor_rider_router());

    router
}

/// Builds the full production StoreOS HTTP stack wrapped OUTSIDE its routing table by
/// `GatewayService` (`ControlFlow` short-circuiting, CORS, CSRF, rate limits, security headers).
pub fn build_router(
    state: AppState,
    cfg: gateway::GatewayConfig,
) -> gateway::edge_guard::GatewayService<axum::Router> {
    gateway::build_gateway_router(state, build_app_router(), cfg)
}

pub use adapters::lock_store::SqlLockAndIdempotencyStore;
#[cfg(feature = "runtime-cloudflare")]
pub use adapters::d1_sql_store::D1SqlStore;
#[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
pub use adapters::sqlite_sql_store::SqliteSqlStore;
pub use adapters::tx_storage::SqlTransactionStorage;
pub use state::AppState;
pub use features::{
    active_runtime_profile, RuntimeFeatureProfile, CF_FREE_CPU_MS_CAP,
    CF_FREE_D1_DAILY_READS_CAP, CF_FREE_D1_DAILY_WRITES_CAP, CF_FREE_DAILY_REQUESTS_CAP,
    CF_FREE_WASM_GZIP_BUDGET_BYTES,
};
pub use migrations_runner::{MigrationSummary, UnifiedMigrationRunner};
pub use runtime::config::{HeavyJobMode, OrchestratorConfig, OutboxMode, TierPreset};
pub use runtime::quota_detector::{PlatformQuotaDetector, QuotaSeverity, QuotaStatusDto};
pub use runtime::switch_router::{
    EffectiveRuntimeRoute, RuntimeSwitchDto, SwitchFlipRouter, UpdateRuntimeSwitchInput,
};

#[cfg(all(test, not(target_arch = "wasm32"), feature = "all-routes"))]
mod tests_admin_vendor_platform;
#[cfg(all(test, not(target_arch = "wasm32"), feature = "all-routes"))]
mod tests_heavy_webhooks_crons;
#[cfg(all(test, not(target_arch = "wasm32"), feature = "all-routes"))]
mod tests_security_matrix;
#[cfg(all(test, not(target_arch = "wasm32"), feature = "surface-commerce"))]
mod tests_vendor_rider;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_adapters_migrations;
#[cfg(all(test, not(target_arch = "wasm32"), feature = "surface-commerce"))]
mod tests_fixtures;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_gateway_pipeline;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_runtime_quota_switch;
#[cfg(all(test, not(target_arch = "wasm32"), feature = "surface-commerce"))]
mod tests_storefront_checkout_saga;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_wasm_smoke;
