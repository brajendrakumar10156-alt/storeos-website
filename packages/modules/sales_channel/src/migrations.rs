//! Idempotent D1/SQLite DDL migrations for `sales_channels`, pivot links,
//! sealed server pixels, creator affiliates, SEO configs, and live funnel counters.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "sales_channel";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS sales_channels (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        description TEXT,
        channel_kind TEXT NOT NULL DEFAULT 'WEBSHOP',
        is_disabled INTEGER NOT NULL DEFAULT 0,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_channels_shop_name_unique ON sales_channels(shop_id, LOWER(name)) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_sales_channels_shop_active ON sales_channels(shop_id, deleted_at_ms, created_at_ms)",
    "CREATE INDEX IF NOT EXISTS idx_sales_channels_shop_disabled ON sales_channels(shop_id, is_disabled) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS product_sales_channels (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        sales_channel_id TEXT NOT NULL,
        product_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_psc_unique ON product_sales_channels(shop_id, sales_channel_id, product_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_psc_product ON product_sales_channels(shop_id, product_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS sales_channel_stock_locations (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        sales_channel_id TEXT NOT NULL,
        stock_location_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_scsl_unique ON sales_channel_stock_locations(shop_id, sales_channel_id, stock_location_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_scsl_location ON sales_channel_stock_locations(shop_id, stock_location_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS channel_pixels (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        sales_channel_id TEXT NOT NULL,
        meta_pixel_id TEXT,
        meta_capi_token_enc TEXT,
        tiktok_pixel_id TEXT,
        tiktok_token_enc TEXT,
        ga4_measurement_id TEXT,
        data_sharing_level TEXT NOT NULL DEFAULT 'MAXIMUM',
        attribution_window TEXT NOT NULL DEFAULT '7D_CLICK_1D_VIEW',
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_channel_pixels_unique ON channel_pixels(shop_id, sales_channel_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS seo_search_console_configs (
        shop_id TEXT PRIMARY KEY,
        gsc_txt_record TEXT,
        indexnow_key TEXT,
        llms_txt_enabled INTEGER NOT NULL DEFAULT 1,
        sitemap_last_ping_ms INTEGER,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS creator_affiliate_codes (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        sales_channel_id TEXT,
        ref_code TEXT NOT NULL,
        creator_name TEXT NOT NULL,
        commission_bps INTEGER NOT NULL,
        hold_window_days INTEGER NOT NULL DEFAULT 14,
        attributed_paise INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_affiliates_ref_unique ON creator_affiliate_codes(shop_id, ref_code) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_affiliates_shop ON creator_affiliate_codes(shop_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS live_funnel_counters (
        shop_id TEXT NOT NULL,
        sales_channel_id TEXT NOT NULL,
        active_carts INTEGER NOT NULL DEFAULT 0,
        checking_out INTEGER NOT NULL DEFAULT 0,
        purchased_count INTEGER NOT NULL DEFAULT 0,
        purchased_paise INTEGER NOT NULL DEFAULT 0,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, sales_channel_id)
    )",
];

/// Validates D1 constraints and creates all `sales_channel` tables atomically.
pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
