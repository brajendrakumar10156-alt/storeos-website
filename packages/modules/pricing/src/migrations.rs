//! D1/SQLite schema migrations for `storeos-pricing`.
//! Uses `amount_minor` (`INTEGER`, `0/2/3/4` currency minor units) + `raw_amount_str` (`rust_decimal`),
//! partial unique indexes (`WHERE deleted_at_ms IS NULL`), EU Omnibus 30d `price_histories`,
//! dynamic `price_list_rules` + `price_rules`, and `currency_pricing_rules` charm rounding.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "pricing";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS price_sets (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        variant_id TEXT NOT NULL,
        title TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_price_sets_shop_variant ON price_sets(shop_id, variant_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS price_lists (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        title TEXT NOT NULL,
        description TEXT NOT NULL DEFAULT '',
        list_type TEXT NOT NULL DEFAULT 'SALE',
        status TEXT NOT NULL DEFAULT 'DRAFT',
        precedence_priority INTEGER NOT NULL DEFAULT 0,
        merge_allowed INTEGER NOT NULL DEFAULT 1,
        starts_at_ms INTEGER,
        ends_at_ms INTEGER,
        rules_count INTEGER NOT NULL DEFAULT 0,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_price_lists_active_win ON price_lists(shop_id, status, starts_at_ms, ends_at_ms) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS price_list_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        price_list_id TEXT NOT NULL,
        attribute TEXT NOT NULL,
        values_json TEXT NOT NULL DEFAULT '[]',
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_price_list_rules_attr_unique ON price_list_rules(shop_id, price_list_id, attribute) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_price_list_rules_list ON price_list_rules(shop_id, price_list_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS price_list_products (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        price_list_id TEXT NOT NULL,
        product_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_price_list_products_unique ON price_list_products(shop_id, price_list_id, product_id)",
    "CREATE TABLE IF NOT EXISTS prices (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        price_set_id TEXT NOT NULL,
        price_list_id TEXT,
        title TEXT,
        currency_code TEXT NOT NULL,
        amount_minor INTEGER NOT NULL,
        raw_amount_str TEXT NOT NULL,
        compare_at_minor INTEGER,
        cost_minor INTEGER,
        min_margin_minor INTEGER,
        max_margin_minor INTEGER,
        max_discount_bps INTEGER,
        formula_mode TEXT NOT NULL DEFAULT 'FIXED',
        formula_bps INTEGER NOT NULL DEFAULT 0,
        formula_round_multiple INTEGER,
        formula_surcharge_minor INTEGER NOT NULL DEFAULT 0,
        min_quantity INTEGER NOT NULL DEFAULT 1,
        max_quantity INTEGER,
        seller_id TEXT,
        rules_count INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_prices_lookup ON prices(shop_id, price_set_id, currency_code, price_list_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_prices_list ON prices(shop_id, price_list_id) WHERE deleted_at_ms IS NULL AND price_list_id IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS price_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        price_id TEXT NOT NULL,
        attribute TEXT NOT NULL,
        value TEXT NOT NULL,
        operator TEXT NOT NULL DEFAULT 'EQ',
        priority INTEGER NOT NULL DEFAULT 0,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_price_rules_unique ON price_rules(shop_id, price_id, attribute, operator) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_price_rules_attr_val ON price_rules(shop_id, attribute, value, price_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS price_preferences (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        attribute TEXT NOT NULL,
        value TEXT,
        is_tax_inclusive INTEGER NOT NULL DEFAULT 1,
        default_tax_bps INTEGER NOT NULL DEFAULT 0,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_price_prefs_attr_val ON price_preferences(shop_id, attribute, COALESCE(value, '')) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS currency_pricing_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        charm_ending_minor INTEGER,
        fx_margin_bps INTEGER NOT NULL DEFAULT 0,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_curr_pricing_rules_unique ON currency_pricing_rules(shop_id, currency_code) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS price_histories (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        price_set_id TEXT NOT NULL,
        variant_id TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        amount_minor INTEGER NOT NULL,
        compare_at_minor INTEGER,
        seller_id TEXT,
        reason TEXT NOT NULL DEFAULT 'BASE_PRICE_SET',
        recorded_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_price_histories_omnibus ON price_histories(shop_id, price_set_id, currency_code, recorded_at_ms DESC)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
