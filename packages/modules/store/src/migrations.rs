//! Idempotent D1/SQLite DDL for `stores`, `store_currencies`, and `store_locales`.

use crate::migrations_v2::build_steps;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_versioned_migrations;

pub const MODULE_KEY: &str = "store";
pub const SCHEMA_VERSION: u32 = 2;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS stores (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        slug TEXT NOT NULL,
        primary_domain TEXT,
        timezone TEXT NOT NULL DEFAULT 'Asia/Kolkata',
        default_sales_channel_id TEXT,
        default_region_id TEXT,
        default_location_id TEXT,
        subscription_state TEXT NOT NULL DEFAULT 'TRIAL',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_stores_slug_unique ON stores(slug) WHERE deleted_at_ms IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_stores_domain_unique ON stores(primary_domain) WHERE deleted_at_ms IS NULL AND primary_domain IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_stores_deleted_at ON stores(deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS store_currencies (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        is_default INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, currency_code)
    )",
    "CREATE INDEX IF NOT EXISTS idx_store_currencies_shop ON store_currencies(shop_id)",
    "CREATE TABLE IF NOT EXISTS store_locales (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        locale_code TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, locale_code)
    )",
    "CREATE INDEX IF NOT EXISTS idx_store_locales_shop ON store_locales(shop_id)",
    "CREATE TABLE IF NOT EXISTS store_domains (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        sales_channel_id TEXT,
        domain TEXT NOT NULL,
        locale_code TEXT,
        region_id TEXT,
        currency_code TEXT,
        is_primary INTEGER NOT NULL DEFAULT 0,
        is_redirect_to_primary INTEGER NOT NULL DEFAULT 0,
        verification_status TEXT NOT NULL DEFAULT 'PENDING',
        verification_token TEXT NOT NULL,
        ssl_status TEXT NOT NULL DEFAULT 'PENDING',
        verified_at_ms INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (is_primary IN (0, 1)),
        CHECK (is_redirect_to_primary IN (0, 1))
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_store_domains_host ON store_domains(domain) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_store_domains_shop ON store_domains(shop_id, is_primary) WHERE deleted_at_ms IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_store_domains_one_primary ON store_domains(shop_id) WHERE is_primary = 1 AND deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS store_policies (
        shop_id TEXT PRIMARY KEY,
        is_maintenance_mode INTEGER NOT NULL DEFAULT 0,
        maintenance_message TEXT,
        allow_guest_checkout INTEGER NOT NULL DEFAULT 1,
        require_customer_email_verification INTEGER NOT NULL DEFAULT 0,
        require_account_confirmation INTEGER NOT NULL DEFAULT 0,
        checkout_reservation_ttl_secs INTEGER NOT NULL DEFAULT 900,
        max_digital_downloads INTEGER NOT NULL DEFAULT 5,
        digital_link_ttl_secs INTEGER NOT NULL DEFAULT 86400,
        order_number_prefix TEXT NOT NULL DEFAULT 'ORD-',
        min_password_length INTEGER NOT NULL DEFAULT 8,
        default_tax_included INTEGER NOT NULL DEFAULT 1,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        CHECK (is_maintenance_mode IN (0, 1)),
        CHECK (allow_guest_checkout IN (0, 1)),
        CHECK (require_customer_email_verification IN (0, 1)),
        CHECK (require_account_confirmation IN (0, 1)),
        CHECK (default_tax_included IN (0, 1)),
        CHECK (checkout_reservation_ttl_secs >= 0),
        CHECK (max_digital_downloads >= 0),
        CHECK (digital_link_ttl_secs >= 0),
        CHECK (min_password_length >= 8 AND min_password_length <= 128)
    )",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    let steps = build_steps(DDL_STATEMENTS);
    apply_versioned_migrations(store, MODULE_KEY, &steps, now_ms)
        .await
        .map(|_| ())
}
