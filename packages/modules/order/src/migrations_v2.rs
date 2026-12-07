//! Incremental `v2` DDL statements for `storeos-order`:
//! idempotent sync event dedup table, `order_items.returned_quantity`, and `orders.collectable_cod_minor`.

pub const DDL_V2_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS processed_sync_events (
        event_key TEXT NOT NULL,
        shop_id TEXT NOT NULL,
        order_id TEXT NOT NULL,
        event_kind TEXT NOT NULL,
        processed_at_ms INTEGER NOT NULL,
        PRIMARY KEY (shop_id, event_key)
    )",
    "ALTER TABLE order_items ADD COLUMN returned_quantity INTEGER NOT NULL DEFAULT 0",
    "ALTER TABLE orders ADD COLUMN collectable_cod_minor INTEGER NOT NULL DEFAULT 0",
];
