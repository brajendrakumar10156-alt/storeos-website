//! Idempotent D1/SQLite DDL migrations for `storeos-payment`:
//! `payment_collections`, `payment_sessions`, `payment_attempts`, `payments`, `captures`,
//! `refunds`, `refund_reasons`, `account_holders`, `payment_provider_configs`,
//! `universal_gateway_blueprints`, and `webhook_dedup_events`.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "payment";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS payment_collections (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        order_id TEXT,
        region_id TEXT,
        currency_code TEXT NOT NULL,
        amount_minor INTEGER NOT NULL,
        authorized_minor INTEGER NOT NULL DEFAULT 0,
        captured_minor INTEGER NOT NULL DEFAULT 0,
        refunded_minor INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'NOT_PAID',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        completed_at_ms INTEGER,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_pay_col_shop_order
        ON payment_collections(shop_id, order_id) WHERE order_id IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_pay_col_shop_status
        ON payment_collections(shop_id, status, deleted_at_ms, created_at_ms)",
    "CREATE TABLE IF NOT EXISTS payment_sessions (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        payment_collection_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        amount_minor INTEGER NOT NULL,
        gateway_fee_minor INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'PENDING',
        provider_order_id TEXT,
        idempotency_key TEXT NOT NULL,
        workflow_response_key TEXT,
        data_json TEXT NOT NULL DEFAULT '{}',
        expires_at_ms INTEGER NOT NULL,
        version INTEGER NOT NULL DEFAULT 1,
        authorized_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_pay_sess_shop_idem
        ON payment_sessions(shop_id, idempotency_key) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_pay_sess_col
        ON payment_sessions(shop_id, payment_collection_id, status, deleted_at_ms)",
    "CREATE TABLE IF NOT EXISTS payment_attempts (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        payment_session_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        connector_tx_id TEXT,
        status TEXT NOT NULL DEFAULT 'STARTED',
        method_kind TEXT,
        amount_minor INTEGER NOT NULL,
        currency_code TEXT NOT NULL,
        error_code TEXT,
        error_message TEXT,
        attempt_seq INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_pay_attempts_sess
        ON payment_attempts(shop_id, payment_session_id, attempt_seq)",
    "CREATE TABLE IF NOT EXISTS payments (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        payment_collection_id TEXT NOT NULL,
        payment_session_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        provider_payment_id TEXT NOT NULL,
        utr_12digit TEXT,
        currency_code TEXT NOT NULL,
        amount_minor INTEGER NOT NULL,
        captured_minor INTEGER NOT NULL DEFAULT 0,
        refunded_minor INTEGER NOT NULL DEFAULT 0,
        webhook_verified INTEGER NOT NULL DEFAULT 0,
        data_json TEXT NOT NULL DEFAULT '{}',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        captured_at_ms INTEGER,
        canceled_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_payments_shop_provider_pid
        ON payments(shop_id, provider_id, provider_payment_id)",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_payments_shop_utr
        ON payments(shop_id, utr_12digit) WHERE utr_12digit IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_payments_col
        ON payments(shop_id, payment_collection_id)",
    "CREATE TABLE IF NOT EXISTS captures (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        payment_id TEXT NOT NULL,
        amount_minor INTEGER NOT NULL,
        currency_code TEXT NOT NULL,
        connector_capture_id TEXT,
        captured_by TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_captures_payment
        ON captures(shop_id, payment_id, created_at_ms)",
    "CREATE TABLE IF NOT EXISTS refund_reasons (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        label TEXT NOT NULL,
        code TEXT NOT NULL,
        description TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_refund_reasons_shop_code
        ON refund_reasons(shop_id, code)",
    "CREATE TABLE IF NOT EXISTS refunds (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        payment_id TEXT NOT NULL,
        payment_collection_id TEXT NOT NULL,
        refund_reason_id TEXT,
        amount_minor INTEGER NOT NULL,
        currency_code TEXT NOT NULL,
        method TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'PENDING_GATEWAY',
        idempotency_key TEXT,
        connector_refund_id TEXT,
        note TEXT,
        requires_owner_approval INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_refunds_shop_idem
        ON refunds(shop_id, idempotency_key) WHERE idempotency_key IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_refunds_payment
        ON refunds(shop_id, payment_id, status)",
    "CREATE TABLE IF NOT EXISTS account_holders (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        customer_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        external_id TEXT NOT NULL,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_account_holders_cust_prov
        ON account_holders(shop_id, customer_id, provider_id)",
    "CREATE TABLE IF NOT EXISTS payment_provider_configs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        display_name TEXT NOT NULL,
        environment TEXT NOT NULL DEFAULT 'LIVE',
        is_enabled INTEGER NOT NULL DEFAULT 1,
        fee_bps INTEGER NOT NULL DEFAULT 200,
        priority_rank INTEGER NOT NULL DEFAULT 100,
        public_key_id TEXT,
        sealed_credentials TEXT,
        sealed_webhook_secret TEXT,
        extra_config_json TEXT NOT NULL DEFAULT '{}',
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_provider_configs_shop_prov
        ON payment_provider_configs(shop_id, provider_id)",
    "CREATE TABLE IF NOT EXISTS universal_gateway_blueprints (
        shop_id TEXT NOT NULL,
        provider_slug TEXT NOT NULL,
        display_name TEXT NOT NULL,
        create_url TEXT NOT NULL,
        capture_url TEXT,
        refund_url TEXT,
        status_url TEXT,
        auth_scheme TEXT NOT NULL DEFAULT 'bearer',
        auth_header_name TEXT,
        payload_template_json TEXT NOT NULL,
        order_id_json_path TEXT NOT NULL DEFAULT 'id',
        client_token_json_path TEXT,
        webhook_sig_header TEXT NOT NULL DEFAULT 'x-webhook-signature',
        webhook_algorithm TEXT NOT NULL DEFAULT 'hmac_sha256_hex',
        priority INTEGER NOT NULL DEFAULT 200,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, provider_slug)
    )",
    "CREATE TABLE IF NOT EXISTS webhook_dedup_events (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        external_event_key TEXT NOT NULL,
        processed_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_webhook_dedup_unique
        ON webhook_dedup_events(shop_id, provider_id, external_event_key)",
    "CREATE TABLE IF NOT EXISTS payment_ledger_entries (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        reference_type TEXT NOT NULL,
        reference_id TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_ledger_entries_ref
        ON payment_ledger_entries(shop_id, reference_type, reference_id)",
    "CREATE TABLE IF NOT EXISTS payment_ledger_postings (
        id TEXT PRIMARY KEY,
        entry_id TEXT NOT NULL,
        shop_id TEXT NOT NULL,
        seq INTEGER NOT NULL,
        account_code TEXT NOT NULL,
        account_kind TEXT NOT NULL,
        direction TEXT NOT NULL CHECK (direction IN ('DEBIT', 'CREDIT')),
        amount_minor INTEGER NOT NULL CHECK (amount_minor > 0),
        currency_code TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_ledger_postings_entry
        ON payment_ledger_postings(shop_id, entry_id, seq)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
