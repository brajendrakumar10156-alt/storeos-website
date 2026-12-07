//! Incremental D1/SQLite `v1 -> v2` schema migration for `storeos-stock-location`:
//! `CoordE7` geo coordinates, geofence polygons/zones, and IST holiday calendars (`0` SQL FKs).

use storeos_mod_common::MigrationStep;

pub const V2_UPGRADE_STATEMENTS: &[&str] = &[
    "ALTER TABLE stock_location_addresses ADD COLUMN lat_e7 INTEGER",
    "ALTER TABLE stock_location_addresses ADD COLUMN lng_e7 INTEGER",
    "ALTER TABLE stock_location_addresses ADD COLUMN geolocalized_at_ms INTEGER",
    "ALTER TABLE stock_locations ADD COLUMN lat_e7 INTEGER",
    "ALTER TABLE stock_locations ADD COLUMN lng_e7 INTEGER",
    "ALTER TABLE stock_locations ADD COLUMN geofence_radius_m INTEGER",
    "ALTER TABLE stock_locations ADD COLUMN geofence_polygon_json TEXT",
    "CREATE TABLE IF NOT EXISTS stock_location_geofences (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        stock_location_id TEXT NOT NULL,
        name TEXT NOT NULL,
        zone_kind TEXT NOT NULL,
        radius_m INTEGER,
        polygon_json TEXT,
        priority_rank INTEGER NOT NULL DEFAULT 100,
        is_active INTEGER NOT NULL DEFAULT 1,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_sloc_geofences_loc ON stock_location_geofences(shop_id, stock_location_id, is_active, priority_rank) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS stock_location_holidays (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        stock_location_id TEXT,
        holiday_date_yyyymmdd INTEGER NOT NULL,
        is_half_day INTEGER NOT NULL DEFAULT 0,
        is_weekly_off INTEGER NOT NULL DEFAULT 0,
        label TEXT NOT NULL,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_sloc_holidays_unique ON stock_location_holidays(shop_id, COALESCE(stock_location_id, '__SHOP__'), holiday_date_yyyymmdd) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_sloc_holidays_lookup ON stock_location_holidays(shop_id, holiday_date_yyyymmdd) WHERE deleted_at_ms IS NULL",
];

pub fn build_steps(v1_statements: &'static [&'static str]) -> [MigrationStep; 2] {
    [
        MigrationStep {
            version: 1,
            statements: v1_statements,
        },
        MigrationStep {
            version: 2,
            statements: V2_UPGRADE_STATEMENTS,
        },
    ]
}
