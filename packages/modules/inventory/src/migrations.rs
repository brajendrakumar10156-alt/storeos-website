//! Idempotent Cloudflare D1 / SQLite DDL migrations for `storeos-inventory`.

use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "inventory";
pub const SCHEMA_VERSION: u32 = 1;

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS dropship_suppliers (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        supplier_mode TEXT NOT NULL,
        on_time_rate_bps INTEGER NOT NULL DEFAULT 9000,
        cancellation_rate_bps INTEGER NOT NULL DEFAULT 500,
        dissatisfaction_rate_bps INTEGER NOT NULL DEFAULT 200,
        rto_rate_bps INTEGER NOT NULL DEFAULT 1500,
        auto_confirm_orders INTEGER NOT NULL DEFAULT 0,
        is_active INTEGER NOT NULL DEFAULT 1,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_dropship_suppliers_shop
        ON dropship_suppliers(shop_id, is_active) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS inventory_items (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        variant_id TEXT,
        sku TEXT NOT NULL,
        barcode TEXT,
        unit_scale TEXT NOT NULL DEFAULT 'UNITS',
        dropship_supplier_id TEXT,
        supplier_cost_minor INTEGER NOT NULL DEFAULT 0,
        low_stock_threshold INTEGER NOT NULL DEFAULT 0,
        requires_shipping INTEGER NOT NULL DEFAULT 1,
        title TEXT,
        description TEXT,
        thumbnail TEXT,
        origin_country TEXT,
        hs_code TEXT,
        mid_code TEXT,
        material TEXT,
        weight_grams INTEGER NOT NULL DEFAULT 0,
        length_mm INTEGER NOT NULL DEFAULT 0,
        height_mm INTEGER NOT NULL DEFAULT 0,
        width_mm INTEGER NOT NULL DEFAULT 0,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_inv_items_sku_unique
        ON inventory_items(shop_id, sku) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_inv_items_variant
        ON inventory_items(shop_id, variant_id) WHERE variant_id IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_inv_items_seller
        ON inventory_items(shop_id, seller_id) WHERE seller_id IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS inventory_levels (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        inventory_item_id TEXT NOT NULL,
        location_id TEXT NOT NULL,
        stocked_quantity INTEGER NOT NULL DEFAULT 0,
        reserved_quantity INTEGER NOT NULL DEFAULT 0,
        incoming_quantity INTEGER NOT NULL DEFAULT 0,
        unavailable_quantity INTEGER NOT NULL DEFAULT 0,
        allow_backorder_default INTEGER NOT NULL DEFAULT 0,
        last_op_id TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_inv_levels_item_loc_unique
        ON inventory_levels(shop_id, inventory_item_id, location_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_inv_levels_loc
        ON inventory_levels(shop_id, location_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS reservation_items (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        inventory_item_id TEXT NOT NULL,
        inventory_level_id TEXT NOT NULL,
        location_id TEXT NOT NULL,
        order_id TEXT,
        cart_id TEXT,
        line_item_id TEXT,
        idempotency_key TEXT,
        quantity INTEGER NOT NULL,
        allow_backorder INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'ACTIVE',
        description TEXT,
        external_id TEXT,
        created_by TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        expires_at_ms INTEGER NOT NULL,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_res_items_idem_unique
        ON reservation_items(shop_id, idempotency_key)
        WHERE idempotency_key IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_res_items_expiry
        ON reservation_items(shop_id, status, expires_at_ms) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_res_items_item_loc
        ON reservation_items(shop_id, inventory_item_id, location_id, status) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_res_items_line
        ON reservation_items(shop_id, line_item_id) WHERE line_item_id IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS inventory_lots (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        inventory_level_id TEXT NOT NULL,
        inventory_item_id TEXT NOT NULL,
        location_id TEXT NOT NULL,
        lot_code TEXT NOT NULL,
        qty_available INTEGER NOT NULL,
        cost_per_unit_minor INTEGER NOT NULL DEFAULT 0,
        manufactured_at_ms INTEGER,
        expires_at_ms INTEGER,
        is_quarantined INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_inv_lots_code_unique
        ON inventory_lots(shop_id, inventory_level_id, lot_code) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_inv_lots_fefo
        ON inventory_lots(shop_id, inventory_item_id, is_quarantined, expires_at_ms)
        WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS stock_movements (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        inventory_item_id TEXT NOT NULL,
        inventory_level_id TEXT NOT NULL,
        location_id TEXT NOT NULL,
        lot_id TEXT,
        reservation_id TEXT,
        movement_kind TEXT NOT NULL,
        quantity_delta INTEGER NOT NULL,
        balance_after INTEGER NOT NULL,
        reference_id TEXT,
        actor_id TEXT,
        reason TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_stock_movements_item
        ON stock_movements(shop_id, inventory_item_id, created_at_ms DESC)",
    "CREATE INDEX IF NOT EXISTS idx_stock_movements_level
        ON stock_movements(shop_id, inventory_level_id, created_at_ms DESC)",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, DDL_STATEMENTS, now_ms).await
}
