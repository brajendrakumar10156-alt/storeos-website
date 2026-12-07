//! Idempotent D1/SQLite DDL migrations (Part 1: policies, OTP counters, routes, bridges, templates, rules).

use crate::migrations_ops::DDL_OPS_STATEMENTS;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "notification";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_CORE_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS store_notification_policies (
        shop_id TEXT PRIMARY KEY,
        platform_otp_enabled INTEGER NOT NULL DEFAULT 1,
        store_email_sending_enabled INTEGER NOT NULL DEFAULT 0,
        branded_sender_enabled INTEGER NOT NULL DEFAULT 0,
        allow_platform_email_fallback INTEGER NOT NULL DEFAULT 0,
        email_delivery_mode TEXT NOT NULL DEFAULT 'PLATFORM_OTP_ONLY_SANDBOX',
        platform_otp_daily_cap INTEGER NOT NULL DEFAULT 250,
        otp_per_recipient_daily_limit INTEGER NOT NULL DEFAULT 15,
        otp_per_ip_10m_limit INTEGER NOT NULL DEFAULT 8,
        platform_email_priority_json TEXT NOT NULL DEFAULT '[\"BREVO\",\"RESEND\",\"ZEPTOMAIL\",\"SENDGRID\",\"AMAZON_SES\",\"KUMOMTA\"]',
        high_bounce_pause_threshold_bps INTEGER NOT NULL DEFAULT 1500,
        byo_sms_enabled INTEGER NOT NULL DEFAULT 0,
        byo_whatsapp_enabled INTEGER NOT NULL DEFAULT 0,
        india_dlt_enabled INTEGER NOT NULL DEFAULT 0,
        dlt_principal_entity_id TEXT,
        meta_whatsapp_24h_enforced INTEGER NOT NULL DEFAULT 1,
        quiet_hours_enabled INTEGER NOT NULL DEFAULT 1,
        quiet_hours_start_min INTEGER NOT NULL DEFAULT 1260,
        quiet_hours_end_min INTEGER NOT NULL DEFAULT 540,
        store_timezone TEXT NOT NULL DEFAULT 'Asia/Kolkata',
        multiseller_dedup_enabled INTEGER NOT NULL DEFAULT 1,
        admin_failure_bell_enabled INTEGER NOT NULL DEFAULT 1,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS otp_shop_daily_counters (
        shop_id TEXT NOT NULL,
        utc_day TEXT NOT NULL,
        sent_count INTEGER NOT NULL DEFAULT 0,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, utc_day)
    )",
    "CREATE TABLE IF NOT EXISTS otp_rate_buckets (
        shop_id TEXT NOT NULL,
        scope TEXT NOT NULL,
        bucket_key TEXT NOT NULL,
        sent_count INTEGER NOT NULL DEFAULT 0,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, scope, bucket_key)
    )",
    "CREATE TABLE IF NOT EXISTS notification_provider_routes (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        channel TEXT NOT NULL,
        provider_handle TEXT NOT NULL,
        mailbox_provider TEXT NOT NULL,
        is_byo INTEGER NOT NULL DEFAULT 0,
        priority_rank INTEGER NOT NULL DEFAULT 100,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        rate_per_min_cap INTEGER NOT NULL DEFAULT 120,
        breaker_state TEXT NOT NULL DEFAULT 'CLOSED',
        failure_streak INTEGER NOT NULL DEFAULT 0,
        cooldown_until_ms INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_notif_routes_unique ON notification_provider_routes(shop_id, channel, provider_handle) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_notif_routes_priority ON notification_provider_routes(shop_id, channel, is_enabled, priority_rank ASC)",
    "CREATE TABLE IF NOT EXISTS custom_channel_bridges (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        preset_kind TEXT NOT NULL,
        channel TEXT NOT NULL,
        mailbox_provider TEXT NOT NULL,
        endpoint_url TEXT NOT NULL,
        auth_header_name TEXT,
        hmac_header_name TEXT,
        body_auth_token_field TEXT,
        custom_headers_json TEXT NOT NULL DEFAULT '[]',
        payload_template TEXT,
        dlt_pe_id TEXT,
        dlt_sender_id TEXT,
        dlt_template_id TEXT,
        auth_secret_sealed TEXT,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_custom_bridges_shop_name ON custom_channel_bridges(shop_id, LOWER(name)) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS notification_dlt_and_wa_templates (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        template_key TEXT NOT NULL,
        locale_code TEXT NOT NULL DEFAULT 'en-IN',
        channel TEXT NOT NULL,
        pe_id TEXT,
        telemarketer_id TEXT,
        sender_id TEXT,
        dlt_template_id TEXT,
        dlt_category TEXT,
        body_text TEXT NOT NULL,
        wa_template_name TEXT,
        wa_category TEXT,
        approval_status TEXT NOT NULL DEFAULT 'PENDING',
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_notif_dlt_wa_unique ON notification_dlt_and_wa_templates(shop_id, template_key, locale_code, channel) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS notification_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        event_glob TEXT NOT NULL,
        is_credential_safe INTEGER NOT NULL DEFAULT 0,
        sort_order INTEGER NOT NULL DEFAULT 100,
        stop_processing INTEGER NOT NULL DEFAULT 0,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        pre_condition_json TEXT,
        post_condition_json TEXT,
        audience_type TEXT NOT NULL,
        audience_role_key TEXT,
        channel_cascade_json TEXT NOT NULL,
        template_key TEXT NOT NULL,
        topic_key TEXT NOT NULL DEFAULT 'transactional',
        delay_secs INTEGER NOT NULL DEFAULT 0,
        cooldown_secs INTEGER NOT NULL DEFAULT 0,
        order_group_dedup INTEGER NOT NULL DEFAULT 1,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_notif_rules_shop_order ON notification_rules(shop_id, is_enabled, sort_order ASC)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    let mut all = Vec::with_capacity(DDL_CORE_STATEMENTS.len() + DDL_OPS_STATEMENTS.len());
    all.extend_from_slice(DDL_CORE_STATEMENTS);
    all.extend_from_slice(DDL_OPS_STATEMENTS);
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, &all, now_ms).await
}
