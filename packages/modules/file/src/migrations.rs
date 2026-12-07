//! Idempotent D1/SQLite DDL migrations for `file_uploads` (media, bundles, KYC, disputes & backups).

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "file";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS file_uploads (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        object_key TEXT NOT NULL,
        file_name TEXT NOT NULL,
        mime_type TEXT NOT NULL,
        purpose TEXT NOT NULL DEFAULT 'PRODUCT_MEDIA',
        access TEXT NOT NULL DEFAULT 'public',
        status TEXT NOT NULL DEFAULT 'READY',
        available INTEGER NOT NULL DEFAULT 1,
        size_bytes INTEGER NOT NULL,
        sha256_hex TEXT NOT NULL DEFAULT '',
        public_url TEXT NOT NULL,
        seo_slug TEXT,
        width_px INTEGER,
        height_px INTEGER,
        duration_secs INTEGER,
        provider_id TEXT NOT NULL DEFAULT 'b2_s3',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_file_uploads_active_key
        ON file_uploads(shop_id, object_key) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_file_uploads_shop_created
        ON file_uploads(shop_id, deleted_at_ms, created_at_ms)",
    "CREATE INDEX IF NOT EXISTS idx_file_uploads_shop_purpose_status
        ON file_uploads(shop_id, purpose, status, deleted_at_ms)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
