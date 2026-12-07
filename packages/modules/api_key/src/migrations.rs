//! Idempotent D1 DDL for `api_keys` & `api_key_sales_channels` partial unique indexes.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::{apply_versioned_migrations, MigrationStep};

pub const MODULE_KEY: &str = "api_key";
pub const SCHEMA_VERSION: u32 = 2;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS api_keys (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        token_hash TEXT NOT NULL,
        salt TEXT NOT NULL DEFAULT '',
        lookup_sha256 TEXT NOT NULL DEFAULT '',
        redacted TEXT NOT NULL,
        title TEXT NOT NULL,
        type TEXT NOT NULL CHECK (type IN ('publishable', 'secret')),
        allowed_origins_json TEXT NOT NULL DEFAULT '[]',
        last_used_at_ms INTEGER,
        created_by TEXT NOT NULL,
        revoked_by TEXT,
        revoked_at_ms INTEGER,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_api_keys_token_unique ON api_keys(token_hash) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_api_keys_shop ON api_keys(shop_id, deleted_at_ms)",
    "CREATE INDEX IF NOT EXISTS idx_api_keys_redacted ON api_keys(redacted) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_api_keys_lookup_sha256 ON api_keys(lookup_sha256) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_api_keys_revoked_at ON api_keys(revoked_at_ms) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_api_keys_type ON api_keys(shop_id, type) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS api_key_sales_channels (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        api_key_id TEXT NOT NULL,
        sales_channel_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_api_key_sc_unique ON api_key_sales_channels(shop_id, api_key_id, sales_channel_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_api_key_sc_key ON api_key_sales_channels(shop_id, api_key_id, deleted_at_ms)",
    "CREATE INDEX IF NOT EXISTS idx_api_key_sc_channel ON api_key_sales_channels(shop_id, sales_channel_id, deleted_at_ms)",
];

pub const V2_UPGRADE_STATEMENTS: &[&str] = &[
    "ALTER TABLE api_keys ADD COLUMN allowed_domain_ids_json TEXT NOT NULL DEFAULT '[]'",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    let steps = [
        MigrationStep {
            version: 1,
            statements: DDL_STATEMENTS,
        },
        MigrationStep {
            version: 2,
            statements: V2_UPGRADE_STATEMENTS,
        },
    ];
    apply_versioned_migrations(store, MODULE_KEY, &steps, now_ms)
        .await
        .map(|_| ())
}
