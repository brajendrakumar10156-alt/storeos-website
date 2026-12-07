//! Idempotent Cloudflare D1 / SQLite DDL migrations for `storeos-loyalty` (9 tables, Zero FKs).

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "loyalty";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS loyalty_programs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        currency_code TEXT NOT NULL DEFAULT 'INR',
        name TEXT NOT NULL,
        points_label TEXT NOT NULL DEFAULT 'Coins',
        is_active INTEGER NOT NULL DEFAULT 1,
        is_default INTEGER NOT NULL DEFAULT 0,
        earn_points_per_unit INTEGER NOT NULL,
        spend_unit_minor INTEGER NOT NULL,
        min_order_minor INTEGER NOT NULL DEFAULT 0,
        redemption_value_per_point_minor INTEGER NOT NULL,
        min_redeem_points INTEGER NOT NULL DEFAULT 1,
        max_redeem_bps INTEGER NOT NULL DEFAULT 10000,
        exclude_tax INTEGER NOT NULL DEFAULT 1,
        exclude_shipping INTEGER NOT NULL DEFAULT 1,
        exclude_giftcard_purchase INTEGER NOT NULL DEFAULT 1,
        exclude_credit_tender INTEGER NOT NULL DEFAULT 1,
        point_expiry_days INTEGER,
        hold_ttl_ms INTEGER NOT NULL DEFAULT 900000,
        clawback_policy TEXT NOT NULL DEFAULT 'ALLOW_NEGATIVE_DEBT',
        earn_trigger_prepaid TEXT NOT NULL DEFAULT 'ON_PAID',
        earn_trigger_cod TEXT NOT NULL DEFAULT 'ON_DELIVERED',
        tier_eval_window_days INTEGER,
        allow_tier_downgrade INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_loy_prog_default
     ON loyalty_programs(shop_id, currency_code) WHERE is_default = 1 AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_loy_prog_shop
     ON loyalty_programs(shop_id, is_active, currency_code) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS loyalty_tiers (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        program_id TEXT NOT NULL,
        slug TEXT NOT NULL,
        name TEXT NOT NULL,
        rank_order INTEGER NOT NULL,
        min_spend_minor INTEGER NOT NULL,
        earn_multiplier_bps INTEGER NOT NULL DEFAULT 10000,
        extra_perks_json TEXT NOT NULL DEFAULT '{}',
        badge_color TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_loy_tier_slug
     ON loyalty_tiers(shop_id, program_id, LOWER(slug)) WHERE deleted_at_ms IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_loy_tier_rank
     ON loyalty_tiers(shop_id, program_id, rank_order) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_loy_tier_lookup
     ON loyalty_tiers(shop_id, program_id, min_spend_minor ASC, rank_order ASC) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS loyalty_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        program_id TEXT NOT NULL,
        rule_kind TEXT NOT NULL,
        title TEXT NOT NULL,
        event_name TEXT,
        conditions_json TEXT NOT NULL DEFAULT '{}',
        bonus_points INTEGER NOT NULL DEFAULT 0,
        multiplier_bps INTEGER NOT NULL DEFAULT 10000,
        max_points_cap INTEGER,
        starts_at_ms INTEGER,
        ends_at_ms INTEGER,
        once_per_customer INTEGER NOT NULL DEFAULT 0,
        is_active INTEGER NOT NULL DEFAULT 1,
        priority INTEGER NOT NULL DEFAULT 100,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_loy_rules_prog
     ON loyalty_rules(shop_id, program_id, is_active, priority ASC) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS loyalty_rewards (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        program_id TEXT NOT NULL,
        reward_kind TEXT NOT NULL,
        title TEXT NOT NULL,
        points_cost INTEGER NOT NULL,
        reward_value_minor INTEGER NOT NULL DEFAULT 0,
        discount_bps INTEGER NOT NULL DEFAULT 0,
        discount_cap_minor INTEGER,
        min_tier_rank INTEGER NOT NULL DEFAULT 0,
        stock_remaining INTEGER,
        is_active INTEGER NOT NULL DEFAULT 1,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_loy_rewards_prog
     ON loyalty_rewards(shop_id, program_id, is_active, points_cost ASC) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS loyalty_accounts (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        program_id TEXT NOT NULL,
        customer_id TEXT NOT NULL,
        currency_code TEXT NOT NULL DEFAULT 'INR',
        points_balance INTEGER NOT NULL DEFAULT 0,
        held_points INTEGER NOT NULL DEFAULT 0,
        debt_points INTEGER NOT NULL DEFAULT 0,
        lifetime_earned INTEGER NOT NULL DEFAULT 0,
        lifetime_redeemed INTEGER NOT NULL DEFAULT 0,
        lifetime_spend_minor INTEGER NOT NULL DEFAULT 0,
        current_tier_id TEXT,
        current_tier_slug TEXT,
        current_tier_rank INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_loy_acct_cust
     ON loyalty_accounts(shop_id, program_id, customer_id)",
    "CREATE INDEX IF NOT EXISTS idx_loy_acct_shop_cust
     ON loyalty_accounts(shop_id, customer_id)",
    "CREATE TABLE IF NOT EXISTS loyalty_spend_events (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        account_id TEXT NOT NULL,
        program_id TEXT NOT NULL,
        order_id TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        amount_minor INTEGER NOT NULL,
        occurred_at_ms INTEGER NOT NULL,
        idempotency_key TEXT
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_loy_spend_idem
     ON loyalty_spend_events(shop_id, account_id, idempotency_key) WHERE idempotency_key IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_loy_spend_window
     ON loyalty_spend_events(shop_id, account_id, occurred_at_ms DESC)",
    "CREATE TABLE IF NOT EXISTS loyalty_points_lots (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        account_id TEXT NOT NULL,
        program_id TEXT NOT NULL,
        source_type TEXT NOT NULL,
        source_id TEXT,
        points_issued INTEGER NOT NULL,
        points_remaining INTEGER NOT NULL,
        expires_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_loy_lots_fifo
     ON loyalty_points_lots(shop_id, account_id, COALESCE(expires_at_ms, 9223372036854775807) ASC, created_at_ms ASC)
     WHERE points_remaining > 0",
    "CREATE INDEX IF NOT EXISTS idx_loy_lots_exp
     ON loyalty_points_lots(shop_id, expires_at_ms ASC)
     WHERE points_remaining > 0 AND expires_at_ms IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_loy_lots_source
     ON loyalty_points_lots(shop_id, account_id, source_type, source_id)",
    "CREATE TABLE IF NOT EXISTS loyalty_holds (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        account_id TEXT NOT NULL,
        program_id TEXT NOT NULL,
        reward_id TEXT,
        idempotency_key TEXT NOT NULL,
        holder_type TEXT NOT NULL,
        holder_id TEXT NOT NULL,
        points_held INTEGER NOT NULL,
        value_minor INTEGER NOT NULL,
        status TEXT NOT NULL DEFAULT 'HELD',
        expires_at_ms INTEGER NOT NULL,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_loy_hold_idem
     ON loyalty_holds(shop_id, idempotency_key)",
    "CREATE INDEX IF NOT EXISTS idx_loy_hold_exp
     ON loyalty_holds(shop_id, status, expires_at_ms)",
    "CREATE INDEX IF NOT EXISTS idx_loy_hold_acct
     ON loyalty_holds(shop_id, account_id, status, expires_at_ms ASC)",
    "CREATE TABLE IF NOT EXISTS loyalty_transactions (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        account_id TEXT NOT NULL,
        idempotency_key TEXT,
        tx_kind TEXT NOT NULL,
        points_delta INTEGER NOT NULL,
        balance_after INTEGER NOT NULL,
        debt_after INTEGER NOT NULL DEFAULT 0,
        lot_id TEXT,
        hold_id TEXT,
        reference_type TEXT,
        reference_id TEXT,
        note TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_loy_tx_idem
     ON loyalty_transactions(shop_id, account_id, idempotency_key) WHERE idempotency_key IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_loy_tx_acct_time
     ON loyalty_transactions(shop_id, account_id, created_at_ms DESC)",
    "CREATE INDEX IF NOT EXISTS idx_loy_tx_rule_once
     ON loyalty_transactions(shop_id, account_id, tx_kind, reference_type, reference_id)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
