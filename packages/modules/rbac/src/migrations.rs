//! Idempotent D1 DDL for `rbac_roles`, `rbac_policies`, `rbac_role_policies`,
//! `rbac_role_parents`, and `rbac_role_assignments` using partial unique indexes (`WHERE deleted_at_ms IS NULL`).

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "rbac";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS rbac_roles (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        description TEXT,
        is_active INTEGER NOT NULL DEFAULT 1,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_rbac_roles_name_unique ON rbac_roles(shop_id, name) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_rbac_roles_shop ON rbac_roles(shop_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS rbac_policies (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        perm_key TEXT NOT NULL,
        resource TEXT NOT NULL,
        operation TEXT NOT NULL,
        name TEXT,
        description TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_rbac_policies_key_unique ON rbac_policies(shop_id, perm_key) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_rbac_policies_shop ON rbac_policies(shop_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS rbac_role_policies (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        role_id TEXT NOT NULL,
        policy_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_rbac_role_policies_unique ON rbac_role_policies(shop_id, role_id, policy_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_rbac_rp_role ON rbac_role_policies(shop_id, role_id)",
    "CREATE TABLE IF NOT EXISTS rbac_role_parents (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        role_id TEXT NOT NULL,
        parent_role_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_rbac_role_parents_unique ON rbac_role_parents(shop_id, role_id, parent_role_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_rbac_rp_parent ON rbac_role_parents(shop_id, role_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS rbac_role_assignments (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        role_id TEXT NOT NULL,
        reference TEXT NOT NULL,
        reference_id TEXT NOT NULL,
        scope TEXT,
        scope_id TEXT,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_rbac_assign_scoped_unique ON rbac_role_assignments(shop_id, role_id, scope, scope_id, reference, reference_id) WHERE scope IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_rbac_assign_unscoped_unique ON rbac_role_assignments(shop_id, role_id, reference, reference_id) WHERE scope IS NULL AND scope_id IS NULL AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_rbac_assign_ref ON rbac_role_assignments(shop_id, reference, reference_id, deleted_at_ms)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
