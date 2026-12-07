//! Idempotent D1 DDL for global `users`, multi-store `shop_memberships`, and `user_invites`.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "user";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS users (
        id TEXT PRIMARY KEY,
        email TEXT NOT NULL,
        first_name TEXT,
        last_name TEXT,
        avatar_url TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_users_email_unique ON users(email) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS shop_memberships (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        user_id TEXT NOT NULL,
        role_id TEXT,
        role_preset TEXT NOT NULL DEFAULT 'custom',
        custom_permissions_json TEXT NOT NULL DEFAULT '[]',
        is_owner INTEGER NOT NULL DEFAULT 0,
        is_active INTEGER NOT NULL DEFAULT 1,
        token_version INTEGER NOT NULL DEFAULT 1,
        allowed_shift_start_ist INTEGER,
        allowed_shift_end_ist INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_shop_memberships_shop_user ON shop_memberships(shop_id, user_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_shop_memberships_shop ON shop_memberships(shop_id, is_active, deleted_at_ms)",
    "CREATE INDEX IF NOT EXISTS idx_shop_memberships_user_owner ON shop_memberships(user_id, is_owner, is_active, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS user_invites (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        email TEXT NOT NULL,
        role_id TEXT,
        role_preset TEXT NOT NULL DEFAULT 'custom',
        permissions_json TEXT NOT NULL DEFAULT '[]',
        token_hash TEXT NOT NULL,
        invited_by TEXT NOT NULL,
        expires_at_ms INTEGER NOT NULL,
        accepted_at_ms INTEGER,
        revoked_at_ms INTEGER,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_user_invites_token_hash ON user_invites(token_hash)",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_user_invites_shop_email_pending ON user_invites(shop_id, email) WHERE deleted_at_ms IS NULL AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_user_invites_shop ON user_invites(shop_id, accepted_at_ms, revoked_at_ms, deleted_at_ms)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
