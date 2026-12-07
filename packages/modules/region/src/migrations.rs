//! Idempotent D1/SQLite DDL migrations for `regions`, `region_countries`, and `region_payment_providers`.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "region";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS regions (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        automatic_taxes INTEGER NOT NULL DEFAULT 1,
        is_tax_inclusive INTEGER NOT NULL DEFAULT 1,
        fulfillment_providers_json TEXT NOT NULL DEFAULT '[]',
        market_tier TEXT NOT NULL DEFAULT 'INTERNATIONAL',
        priority_rank INTEGER NOT NULL DEFAULT 1000,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_regions_shop_name_unique ON regions(shop_id, LOWER(name)) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_regions_shop_priority ON regions(shop_id, deleted_at_ms, priority_rank, name)",
    "CREATE TABLE IF NOT EXISTS region_countries (
        shop_id TEXT NOT NULL,
        iso_2 TEXT NOT NULL,
        iso_3 TEXT NOT NULL,
        num_code TEXT NOT NULL,
        name TEXT NOT NULL,
        display_name TEXT NOT NULL,
        region_id TEXT,
        market_tier TEXT NOT NULL DEFAULT 'INTERNATIONAL',
        priority_rank INTEGER NOT NULL DEFAULT 1000,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, iso_2)
    )",
    "CREATE INDEX IF NOT EXISTS idx_region_countries_region ON region_countries(shop_id, region_id, priority_rank)",
    "CREATE TABLE IF NOT EXISTS region_payment_providers (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        region_id TEXT NOT NULL,
        payment_provider_id TEXT NOT NULL,
        is_default INTEGER NOT NULL DEFAULT 0,
        display_order INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_rpp_unique ON region_payment_providers(shop_id, region_id, payment_provider_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_rpp_region ON region_payment_providers(shop_id, region_id, deleted_at_ms, display_order)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
