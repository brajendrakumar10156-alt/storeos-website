//! Idempotent D1/SQLite DDL for `storeos-auth` identities, providers, MFA, verification,
//! password resets, BYO OTP channels, OAuth states/configs/accounts, trusted devices, and token versions.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "auth";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS auth_identities (
        id TEXT PRIMARY KEY,
        app_metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE TABLE IF NOT EXISTS provider_identities (
        id TEXT PRIMARY KEY,
        auth_identity_id TEXT NOT NULL,
        tenant_scope TEXT NOT NULL DEFAULT 'global',
        provider TEXT NOT NULL,
        entity_id TEXT NOT NULL,
        user_metadata_json TEXT NOT NULL DEFAULT '{}',
        provider_metadata_json TEXT NOT NULL DEFAULT '{}',
        password_updated_at_ms INTEGER,
        is_email_verified INTEGER NOT NULL DEFAULT 0,
        is_phone_verified INTEGER NOT NULL DEFAULT 0,
        failed_attempts INTEGER NOT NULL DEFAULT 0,
        locked_until_ms INTEGER,
        last_login_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_provider_identity_active
        ON provider_identities(tenant_scope, provider, entity_id)
        WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_provider_identities_auth
        ON provider_identities(auth_identity_id)
        WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS auth_mfa_factors (
        id TEXT PRIMARY KEY,
        auth_identity_id TEXT NOT NULL,
        provider TEXT NOT NULL DEFAULT 'totp',
        status TEXT NOT NULL DEFAULT 'pending',
        provider_metadata_json TEXT NOT NULL DEFAULT '{}',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        last_used_step INTEGER,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_mfa_factor_identity_provider_active
        ON auth_mfa_factors(auth_identity_id, provider)
        WHERE deleted_at_ms IS NULL AND status IN ('pending', 'enabled')",
    "CREATE TABLE IF NOT EXISTS auth_mfa_recovery_codes (
        id TEXT PRIMARY KEY,
        auth_identity_id TEXT NOT NULL,
        code_hash TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_mfa_recovery_code_active
        ON auth_mfa_recovery_codes(auth_identity_id, code_hash)
        WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS auth_mfa_challenges (
        id TEXT PRIMARY KEY,
        tenant_scope TEXT NOT NULL DEFAULT 'global',
        auth_identity_id TEXT NOT NULL,
        auth_provider TEXT,
        attempts INTEGER NOT NULL DEFAULT 0,
        max_attempts INTEGER NOT NULL DEFAULT 5,
        expires_at_ms INTEGER NOT NULL,
        completed_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_mfa_challenges_identity
        ON auth_mfa_challenges(auth_identity_id, expires_at_ms)",
    "CREATE TABLE IF NOT EXISTS auth_password_reset_tokens (
        id TEXT PRIMARY KEY,
        tenant_scope TEXT NOT NULL DEFAULT 'global',
        auth_identity_id TEXT NOT NULL,
        provider_identity_id TEXT NOT NULL,
        provider TEXT NOT NULL,
        entity_id TEXT NOT NULL,
        token_hash TEXT NOT NULL,
        expires_at_ms INTEGER NOT NULL,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_pw_reset_token_hash
        ON auth_password_reset_tokens(token_hash)
        WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_pw_reset_provider_id
        ON auth_password_reset_tokens(provider_identity_id)
        WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS auth_verifications (
        id TEXT PRIMARY KEY,
        auth_identity_id TEXT NOT NULL,
        entity_id TEXT NOT NULL,
        entity_type TEXT NOT NULL,
        code_provider TEXT NOT NULL DEFAULT 'token',
        token_hash TEXT,
        verified_at_ms INTEGER,
        requested_at_ms INTEGER NOT NULL,
        expires_at_ms INTEGER NOT NULL,
        provider_metadata_json TEXT NOT NULL DEFAULT '{}',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_auth_verification_identity_entity_active
        ON auth_verifications(auth_identity_id, entity_id, entity_type)
        WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_auth_verification_entity
        ON auth_verifications(entity_id, entity_type)
        WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_auth_verification_token_hash
        ON auth_verifications(token_hash)
        WHERE deleted_at_ms IS NULL AND verified_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS otp_provider_configs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        channel TEXT NOT NULL,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        sender_label TEXT NOT NULL,
        endpoint_url TEXT,
        config_json TEXT NOT NULL DEFAULT '{}',
        api_secret_sealed TEXT,
        updated_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, channel)
    )",
    "CREATE TABLE IF NOT EXISTS otp_challenges (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        target_kind TEXT NOT NULL,
        target_value TEXT NOT NULL,
        subject_kind TEXT NOT NULL,
        purpose TEXT NOT NULL,
        channel TEXT NOT NULL,
        otp_sha256 TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        max_attempts INTEGER NOT NULL DEFAULT 5,
        expires_at_ms INTEGER NOT NULL,
        consumed_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_otp_challenges_lookup
        ON otp_challenges(shop_id, target_kind, target_value, subject_kind, purpose, created_at_ms)",
    "CREATE TABLE IF NOT EXISTS oauth_states (
        state_key TEXT PRIMARY KEY,
        tenant_scope TEXT NOT NULL DEFAULT 'global',
        provider TEXT NOT NULL,
        callback_url TEXT NOT NULL,
        nonce TEXT,
        code_verifier TEXT,
        expires_at_ms INTEGER NOT NULL,
        consumed_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS oauth_provider_configs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        provider TEXT NOT NULL,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        client_id TEXT NOT NULL,
        client_secret_sealed TEXT NOT NULL DEFAULT '',
        redirect_uri_override TEXT,
        allowed_callback_urls_json TEXT NOT NULL DEFAULT '[]',
        updated_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, provider)
    )",
    "CREATE TABLE IF NOT EXISTS oauth_accounts (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        auth_identity_id TEXT NOT NULL,
        provider TEXT NOT NULL,
        provider_subject TEXT NOT NULL,
        email TEXT NOT NULL,
        display_name TEXT,
        avatar_url TEXT,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_oauth_accounts_active
        ON oauth_accounts(shop_id, provider, provider_subject)
        WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_oauth_accounts_shop_auth
        ON oauth_accounts(shop_id, auth_identity_id, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS trusted_devices (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        auth_identity_id TEXT NOT NULL,
        subject_id TEXT NOT NULL,
        subject_kind TEXT NOT NULL,
        target_kind TEXT NOT NULL,
        target_sha256 TEXT NOT NULL,
        token_sha256 TEXT NOT NULL,
        device_fp_hash TEXT NOT NULL,
        country_code TEXT,
        expires_at_ms INTEGER NOT NULL,
        revoked_at_ms INTEGER,
        last_used_at_ms INTEGER NOT NULL,
        created_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, token_sha256)
    )",
    "CREATE INDEX IF NOT EXISTS idx_trusted_devices_lookup
        ON trusted_devices(shop_id, subject_id, device_fp_hash)",
    "CREATE TABLE IF NOT EXISTS auth_token_versions (
        shop_id TEXT NOT NULL,
        subject_id TEXT NOT NULL,
        subject_kind TEXT NOT NULL,
        token_version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY(shop_id, subject_id, subject_kind)
    )",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
