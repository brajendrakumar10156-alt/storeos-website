//! Zero-FK orchestrator schema (`orchestrator_idempotency`, `orchestrator_kv_idempotency`,
//! `orchestrator_locks`, `heavy_jobs`, `runtime_quota_counters`, `runtime_switch_state`,
//! `orchestrator_vendor_members`).

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "orchestrator";
pub const SCHEMA_VERSION: u32 = 1;

pub const ORCHESTRATOR_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS orchestrator_idempotency (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        idem_key TEXT NOT NULL,
        method TEXT NOT NULL,
        path TEXT NOT NULL,
        request_sha256 TEXT NOT NULL,
        state TEXT NOT NULL,
        response_status INTEGER,
        response_body_json TEXT,
        lock_token TEXT NOT NULL,
        expires_at_ms INTEGER NOT NULL,
        created_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, idem_key, method, path)
    )",
    "CREATE INDEX IF NOT EXISTS idx_orch_idem_exp ON orchestrator_idempotency(expires_at_ms)",
    "CREATE TABLE IF NOT EXISTS orchestrator_kv_idempotency (
        scoped_key TEXT PRIMARY KEY,
        state TEXT NOT NULL,
        response_json TEXT,
        expires_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_orch_kv_idem_exp ON orchestrator_kv_idempotency(expires_at_ms)",
    "CREATE TABLE IF NOT EXISTS orchestrator_locks (
        lock_key TEXT PRIMARY KEY,
        owner_token TEXT NOT NULL,
        expires_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_orch_locks_exp ON orchestrator_locks(expires_at_ms)",
    "CREATE TABLE IF NOT EXISTS heavy_jobs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        job_kind TEXT NOT NULL,
        requested_by TEXT NOT NULL,
        params_sha256 TEXT NOT NULL,
        dispatch_mode TEXT NOT NULL,
        job_state TEXT NOT NULL,
        r2_result_key TEXT,
        error_message TEXT,
        job_version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        expires_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_heavy_jobs_shop_state ON heavy_jobs(shop_id, job_state, expires_at_ms)",
    "CREATE TABLE IF NOT EXISTS runtime_quota_counters (
        bucket_key TEXT PRIMARY KEY,
        utc_day TEXT NOT NULL,
        req_count INTEGER NOT NULL DEFAULT 0,
        d1_rows_read INTEGER NOT NULL DEFAULT 0,
        d1_rows_written INTEGER NOT NULL DEFAULT 0,
        github_runs INTEGER NOT NULL DEFAULT 0,
        cloud_run_calls INTEGER NOT NULL DEFAULT 0,
        vps_jobs INTEGER NOT NULL DEFAULT 0,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_quota_utc_day ON runtime_quota_counters(utc_day)",
    "CREATE TABLE IF NOT EXISTS runtime_switch_state (
        id TEXT PRIMARY KEY,
        active_tier TEXT NOT NULL,
        outbox_mode TEXT NOT NULL,
        heavy_job_mode TEXT NOT NULL,
        password_kdf_mode TEXT NOT NULL,
        fallback_on_quota_pct INTEGER NOT NULL DEFAULT 85,
        switch_version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS orchestrator_vendor_members (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        user_id TEXT NOT NULL,
        vendor_id TEXT NOT NULL,
        member_state TEXT NOT NULL DEFAULT 'ACTIVE',
        created_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, user_id, vendor_id)
    )",
    "CREATE INDEX IF NOT EXISTS idx_orch_vendor_user ON orchestrator_vendor_members(shop_id, user_id)",
    "CREATE TABLE IF NOT EXISTS orchestrator_outbox_retries (
        outbox_id TEXT PRIMARY KEY,
        attempts INTEGER NOT NULL DEFAULT 0,
        next_retry_at_ms INTEGER NOT NULL,
        last_error TEXT,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_orch_outbox_retry_at ON orchestrator_outbox_retries(next_retry_at_ms)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, ORCHESTRATOR_DDL, now_ms).await
}
