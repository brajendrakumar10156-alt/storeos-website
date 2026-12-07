//! Idempotent D1/SQLite DDL migrations (`MODULE_KEY = "gift_card"`, `SCHEMA_VERSION = 1`),
//! zero SQL foreign keys, shop-scoped indexes, and double-entry ledger invariants.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "gift_card";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS gift_card_policies (
        shop_id TEXT PRIMARY KEY,
        allow_mpv_zero_gst INTEGER NOT NULL DEFAULT 1,
        allow_spv INTEGER NOT NULL DEFAULT 1,
        allow_cod_for_digital_gift_card INTEGER NOT NULL DEFAULT 0,
        require_pin_for_storefront_redeem INTEGER NOT NULL DEFAULT 0,
        max_failed_pin_attempts INTEGER NOT NULL DEFAULT 5,
        base_lockout_ms INTEGER NOT NULL DEFAULT 60000,
        hold_ttl_ms INTEGER NOT NULL DEFAULT 900000,
        default_expiry_days INTEGER,
        reactivate_expired_on_refund INTEGER NOT NULL DEFAULT 1,
        refund_expiry_grace_days INTEGER NOT NULL DEFAULT 90,
        allow_stacking INTEGER NOT NULL DEFAULT 1,
        max_cards_per_checkout INTEGER NOT NULL DEFAULT 10,
        allow_store_credit_claim INTEGER NOT NULL DEFAULT 1,
        allow_guest_bearer_redeem INTEGER NOT NULL DEFAULT 1,
        default_code_prefix TEXT NOT NULL DEFAULT 'GC',
        default_code_segments INTEGER NOT NULL DEFAULT 4,
        default_segment_len INTEGER NOT NULL DEFAULT 4,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS gift_card_designs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        theme_preset TEXT NOT NULL DEFAULT 'CUSTOM_CRAFT',
        background_color TEXT NOT NULL DEFAULT '#111827',
        text_color TEXT NOT NULL DEFAULT '#FFFFFF',
        accent_color TEXT NOT NULL DEFAULT '#F59E0B',
        background_image_url TEXT,
        logo_url TEXT,
        default_message TEXT,
        custom_fonts_json TEXT NOT NULL DEFAULT '{}',
        allow_custom_message INTEGER NOT NULL DEFAULT 1,
        allow_scheduled_delivery INTEGER NOT NULL DEFAULT 1,
        is_active INTEGER NOT NULL DEFAULT 1,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_gc_design_shop_name
     ON gift_card_designs(shop_id, name) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS gift_card_batches (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        batch_code TEXT NOT NULL,
        title TEXT NOT NULL,
        currency_code TEXT NOT NULL,
        voucher_kind TEXT NOT NULL DEFAULT 'MPV',
        spv_hsn_sac TEXT,
        spv_gst_rate_ppm INTEGER NOT NULL DEFAULT 0,
        spv_cess_ppm INTEGER NOT NULL DEFAULT 0,
        amount_per_card_minor INTEGER NOT NULL,
        requested_qty INTEGER NOT NULL,
        issued_qty INTEGER NOT NULL DEFAULT 0,
        design_id TEXT,
        expires_at_ms INTEGER,
        status TEXT NOT NULL DEFAULT 'COMPLETED',
        created_by TEXT NOT NULL,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, batch_code)
    )",
    "CREATE TABLE IF NOT EXISTS gift_cards (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        batch_id TEXT,
        design_id TEXT,
        code_hmac TEXT NOT NULL,
        code_prefix TEXT NOT NULL DEFAULT 'GC',
        last4 TEXT NOT NULL,
        pin_hash_phc TEXT,
        is_pin_required INTEGER NOT NULL DEFAULT 0,
        currency_code TEXT NOT NULL,
        initial_amount_minor INTEGER NOT NULL,
        topped_up_amount_minor INTEGER NOT NULL DEFAULT 0,
        remaining_amount_minor INTEGER NOT NULL,
        held_amount_minor INTEGER NOT NULL DEFAULT 0,
        voucher_kind TEXT NOT NULL DEFAULT 'MPV',
        spv_hsn_sac TEXT,
        spv_gst_rate_ppm INTEGER NOT NULL DEFAULT 0,
        spv_cess_ppm INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'ACTIVE',
        delivery_status TEXT NOT NULL DEFAULT 'IMMEDIATE',
        deliver_at_ms INTEGER,
        delivered_at_ms INTEGER,
        scheduled_code_sealed TEXT,
        assigned_customer_id TEXT,
        assigned_email_hmac TEXT,
        recipient_name TEXT,
        recipient_contact_sealed TEXT,
        personal_message TEXT,
        purchased_order_id TEXT,
        purchased_order_item_id TEXT,
        purchased_cart_id TEXT,
        expires_at_ms INTEGER,
        failed_pin_attempts INTEGER NOT NULL DEFAULT 0,
        locked_until_ms INTEGER,
        disable_reason TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_gc_shop_code_hmac
     ON gift_cards(shop_id, code_hmac)",
    "CREATE INDEX IF NOT EXISTS idx_gc_shop_status
     ON gift_cards(shop_id, status, created_at_ms DESC) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_gc_shop_customer
     ON gift_cards(shop_id, assigned_customer_id) WHERE assigned_customer_id IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_gc_shop_order
     ON gift_cards(shop_id, purchased_order_id) WHERE purchased_order_id IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_gc_shop_due_delivery
     ON gift_cards(shop_id, delivery_status, deliver_at_ms) WHERE delivery_status = 'PENDING_SCHEDULE'",
    "CREATE TABLE IF NOT EXISTS gift_card_holds (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        gift_card_id TEXT NOT NULL,
        cart_id TEXT NOT NULL,
        order_id TEXT,
        currency_code TEXT NOT NULL,
        held_amount_minor INTEGER NOT NULL,
        captured_amount_minor INTEGER NOT NULL DEFAULT 0,
        released_amount_minor INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'ACTIVE',
        expires_at_ms INTEGER NOT NULL,
        idempotency_key TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_gc_hold_active_card_cart
     ON gift_card_holds(shop_id, gift_card_id, cart_id) WHERE status = 'ACTIVE'",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_gc_hold_idem
     ON gift_card_holds(shop_id, idempotency_key) WHERE idempotency_key IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_gc_hold_exp
     ON gift_card_holds(shop_id, status, expires_at_ms)",
    "CREATE TABLE IF NOT EXISTS gift_card_transactions (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        gift_card_id TEXT NOT NULL,
        hold_id TEXT,
        tx_kind TEXT NOT NULL,
        amount_delta_minor INTEGER NOT NULL,
        held_delta_minor INTEGER NOT NULL DEFAULT 0,
        balance_after_minor INTEGER NOT NULL,
        held_after_minor INTEGER NOT NULL,
        order_id TEXT,
        return_id TEXT,
        cart_id TEXT,
        reference_id TEXT,
        actor_label TEXT NOT NULL,
        reason TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        idempotency_key TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_gc_tx_idem
     ON gift_card_transactions(shop_id, gift_card_id, idempotency_key) WHERE idempotency_key IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_gc_tx_card_time
     ON gift_card_transactions(shop_id, gift_card_id, created_at_ms DESC)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
