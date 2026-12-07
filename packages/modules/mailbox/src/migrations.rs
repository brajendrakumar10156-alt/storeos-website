//! Isolated Mail DB Pool (`MAIL_POOL_*` / `MailDO` SQLite) DDL migrations.
//! Stores ONLY lightweight pointers, credits, and metadata in SQL — full HTML/EML/attachments
//! stay compressed (`lz4_flex`) inside Private Mail Backblaze B2 Vault.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "mailbox";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS store_mail_policies (
        shop_id TEXT PRIMARY KEY,
        mail_pool_slot TEXT NOT NULL DEFAULT 'MAIL_POOL_001',
        inbox_enabled INTEGER NOT NULL DEFAULT 0,
        inbox_credits INTEGER NOT NULL DEFAULT 0,
        storage_quota_bytes INTEGER NOT NULL DEFAULT 1073741824,
        used_b2_bytes INTEGER NOT NULL DEFAULT 0,
        min_msg_charge_bytes INTEGER NOT NULL DEFAULT 4096,
        max_stored_messages INTEGER NOT NULL DEFAULT 25000,
        stored_msg_count INTEGER NOT NULL DEFAULT 0,
        otp_daily_limit INTEGER NOT NULL DEFAULT 500,
        forwarding_enabled INTEGER NOT NULL DEFAULT 0,
        forwarding_fallback_on_exhausted INTEGER NOT NULL DEFAULT 1,
        forwarding_target_email TEXT,
        forwarding_verified INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS mail_credit_ledger (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        delta INTEGER NOT NULL,
        balance_after INTEGER NOT NULL,
        reason TEXT NOT NULL,
        reference_id TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_mail_credit_shop_time ON mail_credit_ledger(shop_id, created_at_ms DESC)",
    "CREATE TABLE IF NOT EXISTS mail_domain_configs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        host TEXT NOT NULL,
        website_cname_target TEXT NOT NULL,
        website_txt_name TEXT NOT NULL,
        website_txt_value TEXT NOT NULL,
        website_status TEXT NOT NULL DEFAULT 'PENDING',
        email_provider TEXT NOT NULL DEFAULT 'RESEND',
        external_domain_id TEXT,
        dkim_records_json TEXT NOT NULL DEFAULT '[]',
        spf_record TEXT NOT NULL,
        dmarc_record TEXT NOT NULL,
        mx_mode TEXT NOT NULL DEFAULT 'EXTERNAL_COEXIST',
        email_status TEXT NOT NULL DEFAULT 'PENDING',
        default_from_email TEXT,
        reply_to_email TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_mail_domains_shop_host ON mail_domain_configs(shop_id, LOWER(host)) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS notification_provider_configs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        provider TEXT NOT NULL,
        channel TEXT NOT NULL,
        is_byo INTEGER NOT NULL DEFAULT 1,
        is_platform_lane INTEGER NOT NULL DEFAULT 0,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        from_email TEXT,
        from_name TEXT,
        region_or_endpoint TEXT,
        secret_enc TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_notif_prov_unique ON notification_provider_configs(shop_id, provider, channel, is_byo) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS notification_templates (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        template_key TEXT NOT NULL,
        locale_code TEXT NOT NULL DEFAULT 'en-IN',
        channel TEXT NOT NULL DEFAULT 'EMAIL',
        subject_tpl TEXT NOT NULL,
        html_tpl TEXT NOT NULL,
        text_tpl TEXT NOT NULL,
        is_active INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_notif_tpl_unique ON notification_templates(shop_id, template_key, locale_code, channel)",
    "CREATE TABLE IF NOT EXISTS notifications (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        idempotency_key TEXT NOT NULL,
        lane TEXT NOT NULL,
        channel TEXT NOT NULL,
        provider TEXT NOT NULL,
        is_byo INTEGER NOT NULL DEFAULT 0,
        credit_deducted INTEGER NOT NULL DEFAULT 0,
        template_key TEXT NOT NULL,
        from_addr TEXT NOT NULL,
        to_masked TEXT NOT NULL,
        status TEXT NOT NULL,
        external_id TEXT,
        error_message TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_notifications_idem ON notifications(shop_id, idempotency_key)",
    "CREATE INDEX IF NOT EXISTS idx_notifications_shop_created ON notifications(shop_id, created_at_ms DESC)",
    "CREATE TABLE IF NOT EXISTS otp_rate_state (
        shop_id TEXT NOT NULL,
        recipient_hash TEXT NOT NULL,
        last_sent_at_ms INTEGER NOT NULL,
        window_start_ms INTEGER NOT NULL,
        window_count INTEGER NOT NULL DEFAULT 1,
        PRIMARY KEY (shop_id, recipient_hash)
    )",
    "CREATE TABLE IF NOT EXISTS email_suppressions (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        email TEXT NOT NULL,
        reason TEXT NOT NULL,
        source_provider TEXT NOT NULL,
        detail TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_email_suppressions_unique ON email_suppressions(shop_id, LOWER(email))",
    "CREATE TABLE IF NOT EXISTS mail_aliases (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        domain_id TEXT,
        alias_email TEXT NOT NULL,
        display_name TEXT NOT NULL,
        forward_to_email TEXT,
        auto_reply_text TEXT,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_mail_aliases_unique ON mail_aliases(shop_id, LOWER(alias_email)) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS mail_threads (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        thread_key TEXT NOT NULL,
        rfc_root_msg_id TEXT,
        customer_email TEXT NOT NULL,
        order_id TEXT,
        subject TEXT NOT NULL,
        snippet_160 TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'OPEN',
        assigned_staff_id TEXT,
        message_count INTEGER NOT NULL DEFAULT 1,
        last_message_at_ms INTEGER NOT NULL,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_mail_threads_key_unique ON mail_threads(shop_id, thread_key)",
    "CREATE INDEX IF NOT EXISTS idx_mail_threads_inbox_list ON mail_threads(shop_id, status, last_message_at_ms DESC)",
    "CREATE INDEX IF NOT EXISTS idx_mail_threads_rfc_root ON mail_threads(shop_id, rfc_root_msg_id) WHERE rfc_root_msg_id IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS mail_messages (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        thread_id TEXT NOT NULL,
        direction TEXT NOT NULL,
        message_id_header TEXT,
        in_reply_to TEXT,
        from_addr TEXT NOT NULL,
        to_addr TEXT NOT NULL,
        subject TEXT NOT NULL,
        snippet_160 TEXT NOT NULL,
        body_b2_key TEXT NOT NULL,
        body_sha256 TEXT NOT NULL,
        compressed_bytes INTEGER NOT NULL,
        raw_bytes INTEGER NOT NULL,
        attachment_keys_json TEXT NOT NULL DEFAULT '[]',
        credit_deducted INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_mail_messages_thread ON mail_messages(shop_id, thread_id, created_at_ms ASC)",
    "CREATE TABLE IF NOT EXISTS mail_vault_archives (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        archive_b2_key TEXT NOT NULL,
        archive_sha256 TEXT NOT NULL,
        thread_count INTEGER NOT NULL,
        compressed_bytes INTEGER NOT NULL,
        cutoff_ms INTEGER NOT NULL,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS webhook_endpoints (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        target_url TEXT NOT NULL,
        event_globs_json TEXT NOT NULL DEFAULT '[]',
        secret_enc TEXT NOT NULL,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE TABLE IF NOT EXISTS webhook_deliveries (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        endpoint_id TEXT NOT NULL,
        event_name TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        signature_header TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'PENDING',
        http_status INTEGER,
        attempts INTEGER NOT NULL DEFAULT 0,
        next_retry_at_ms INTEGER NOT NULL,
        last_error TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_webhook_deliv_pending ON webhook_deliveries(shop_id, status, next_retry_at_ms)",
];

pub async fn apply_migrations(mail_db: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(mail_db, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
