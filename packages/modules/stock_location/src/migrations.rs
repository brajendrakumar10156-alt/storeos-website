//! Idempotent Cloudflare D1 / SQLite DDL migrations for `stock_locations`,
//! `stock_location_addresses`, `stock_location_service_zones`, and fulfillment-set pivots.

use crate::migrations_v2::build_steps;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_versioned_migrations;

pub const MODULE_KEY: &str = "stock_location";
pub const SCHEMA_VERSION: u32 = 2;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS stock_location_addresses (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        address_1 TEXT NOT NULL,
        address_2 TEXT,
        company TEXT,
        city TEXT,
        country_code TEXT NOT NULL DEFAULT 'IN',
        phone TEXT,
        postal_code TEXT,
        province TEXT,
        gst_state_code TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_stock_location_addresses_shop ON stock_location_addresses(shop_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS stock_locations (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        address_id TEXT,
        location_kind TEXT NOT NULL DEFAULT 'WAREHOUSE',
        click_and_collect TEXT NOT NULL DEFAULT 'DISABLED',
        is_private INTEGER NOT NULL DEFAULT 0,
        is_default INTEGER NOT NULL DEFAULT 0,
        priority_rank INTEGER NOT NULL DEFAULT 100,
        dispatch_cutoff_hour_ist INTEGER NOT NULL DEFAULT 17,
        origin_state_code TEXT,
        gstin_branch TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_stock_locations_address_unique ON stock_locations(shop_id, address_id) WHERE address_id IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_stock_locations_name_unique ON stock_locations(shop_id, LOWER(name)) WHERE deleted_at_ms IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_stock_locations_default_unique ON stock_locations(shop_id) WHERE is_default = 1 AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_stock_locations_shop_active ON stock_locations(shop_id, deleted_at_ms, priority_rank, created_at_ms)",
    "CREATE TABLE IF NOT EXISTS stock_location_service_zones (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        stock_location_id TEXT NOT NULL,
        country_code TEXT NOT NULL DEFAULT 'IN',
        postal_prefix TEXT NOT NULL DEFAULT '*',
        state_code TEXT,
        cod_allowed INTEGER NOT NULL DEFAULT 1,
        zone_priority INTEGER NOT NULL DEFAULT 100,
        estimated_min_days INTEGER NOT NULL DEFAULT 2,
        estimated_max_days INTEGER NOT NULL DEFAULT 5,
        is_active INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_sloc_zone_unique ON stock_location_service_zones(shop_id, stock_location_id, country_code, UPPER(postal_prefix)) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_sloc_zone_lookup ON stock_location_service_zones(shop_id, country_code, is_active, zone_priority) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS stock_location_fulfillment_sets (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        stock_location_id TEXT NOT NULL,
        fulfillment_set_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_sloc_fset_unique ON stock_location_fulfillment_sets(shop_id, stock_location_id, fulfillment_set_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_sloc_fset_loc ON stock_location_fulfillment_sets(shop_id, stock_location_id) WHERE deleted_at_ms IS NULL",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    let steps = build_steps(DDL_STATEMENTS);
    apply_versioned_migrations(store, MODULE_KEY, &steps, now_ms)
        .await
        .map(|_| ())
}
