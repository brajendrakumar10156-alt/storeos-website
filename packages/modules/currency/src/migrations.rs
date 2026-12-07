//! Idempotent D1/SQLite DDL migrations for `shop_currencies` and `fx_exchange_rates`.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "currency";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS shop_currencies (
        shop_id TEXT NOT NULL,
        code TEXT NOT NULL,
        numeric_code TEXT,
        symbol TEXT NOT NULL,
        symbol_native TEXT NOT NULL,
        name TEXT NOT NULL,
        name_plural TEXT NOT NULL,
        decimal_digits INTEGER NOT NULL DEFAULT 2,
        rounding_minor_units INTEGER NOT NULL DEFAULT 0,
        tax_inclusive_pricing INTEGER NOT NULL DEFAULT 1,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        is_default INTEGER NOT NULL DEFAULT 0,
        is_legacy INTEGER NOT NULL DEFAULT 0,
        market_tier TEXT NOT NULL DEFAULT 'INTERNATIONAL',
        priority_rank INTEGER NOT NULL DEFAULT 1000,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, code)
    )",
    "CREATE INDEX IF NOT EXISTS idx_shop_currencies_priority ON shop_currencies(shop_id, priority_rank, code)",
    "CREATE INDEX IF NOT EXISTS idx_shop_currencies_enabled ON shop_currencies(shop_id, is_enabled, priority_rank)",
    "CREATE TABLE IF NOT EXISTS fx_exchange_rates (
        shop_id TEXT NOT NULL,
        base_currency TEXT NOT NULL,
        target_currency TEXT NOT NULL,
        to_factor_str TEXT NOT NULL,
        from_factor_str TEXT NOT NULL,
        source TEXT NOT NULL DEFAULT 'manual',
        expires_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, base_currency, target_currency)
    )",
    "CREATE INDEX IF NOT EXISTS idx_fx_rates_shop_base ON fx_exchange_rates(shop_id, base_currency, expires_at_ms)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
