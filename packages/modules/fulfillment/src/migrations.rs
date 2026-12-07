//! Primary D1/SQLite DDL migrations (tables 1..=10) for `storeos-fulfillment`.

use crate::migrations_secondary::SECONDARY_DDL;
use crate::migrations_v2::build_steps;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_versioned_migrations;

pub const MODULE_KEY: &str = "fulfillment";
pub const SCHEMA_VERSION: u32 = 2;

pub const PRIMARY_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS fulfillment_providers (
        id TEXT PRIMARY KEY,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        capabilities_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        CHECK (is_enabled IN (0, 1))
    )",
    "CREATE TABLE IF NOT EXISTS fulfillment_sets (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        name TEXT NOT NULL,
        set_type TEXT NOT NULL DEFAULT 'SHIPPING',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_fsets_shop_name
     ON fulfillment_sets(shop_id, name) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS service_zones (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        fulfillment_set_id TEXT NOT NULL,
        name TEXT NOT NULL,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_szones_set
     ON service_zones(shop_id, fulfillment_set_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS geo_zones (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        service_zone_id TEXT NOT NULL,
        zone_type TEXT NOT NULL,
        is_excluded INTEGER NOT NULL DEFAULT 0,
        country_code TEXT NOT NULL,
        province_code TEXT,
        city TEXT,
        postal_expression TEXT,
        postal_range_start TEXT,
        postal_range_end TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (is_excluded IN (0, 1))
    )",
    "CREATE INDEX IF NOT EXISTS idx_gzones_szone_country
     ON geo_zones(shop_id, service_zone_id, country_code) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS shipping_profiles (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        name TEXT NOT NULL,
        profile_type TEXT NOT NULL DEFAULT 'DEFAULT',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_sprofiles_shop_name
     ON shipping_profiles(shop_id, name) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS shipping_option_types (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        label TEXT NOT NULL,
        description TEXT,
        code TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_sopt_types_shop_code
     ON shipping_option_types(shop_id, code) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS shipping_options (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        service_zone_id TEXT NOT NULL,
        shipping_profile_id TEXT,
        shipping_option_type_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        name TEXT NOT NULL,
        price_type TEXT NOT NULL DEFAULT 'FLAT',
        flat_amount_minor INTEGER NOT NULL DEFAULT 0,
        currency_code TEXT NOT NULL DEFAULT 'INR',
        is_return INTEGER NOT NULL DEFAULT 0,
        is_admin_only INTEGER NOT NULL DEFAULT 0,
        is_tax_inclusive INTEGER NOT NULL DEFAULT 0,
        is_locked_contract INTEGER NOT NULL DEFAULT 0,
        override_cost_minor INTEGER,
        volumetric_divisor INTEGER NOT NULL DEFAULT 5000,
        free_over_minor INTEGER,
        min_weight_grams INTEGER,
        max_weight_grams INTEGER,
        min_order_total_minor INTEGER,
        max_order_total_minor INTEGER,
        estimated_min_days INTEGER NOT NULL DEFAULT 2,
        estimated_max_days INTEGER NOT NULL DEFAULT 5,
        data_json TEXT NOT NULL DEFAULT '{}',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (flat_amount_minor >= 0),
        CHECK (volumetric_divisor > 0),
        CHECK (is_return IN (0, 1)),
        CHECK (is_admin_only IN (0, 1)),
        CHECK (is_tax_inclusive IN (0, 1)),
        CHECK (is_locked_contract IN (0, 1))
    )",
    "CREATE INDEX IF NOT EXISTS idx_sopts_zone_profile
     ON shipping_options(shop_id, service_zone_id, shipping_profile_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS shipping_option_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        shipping_option_id TEXT NOT NULL,
        attribute TEXT NOT NULL,
        operator TEXT NOT NULL,
        value_json TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_sopt_rules_opt
     ON shipping_option_rules(shop_id, shipping_option_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS shipping_price_slabs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        shipping_option_id TEXT NOT NULL,
        calc_basis TEXT NOT NULL DEFAULT 'CHARGEABLE_WEIGHT',
        from_value_minor INTEGER NOT NULL DEFAULT 0,
        to_value_minor INTEGER,
        base_price_minor INTEGER NOT NULL DEFAULT 0,
        per_unit_price_minor INTEGER NOT NULL DEFAULT 0,
        unit_step_minor INTEGER NOT NULL DEFAULT 500,
        margin_bps INTEGER NOT NULL DEFAULT 0,
        fixed_margin_minor INTEGER NOT NULL DEFAULT 0,
        sort_order INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (from_value_minor >= 0),
        CHECK (to_value_minor IS NULL OR to_value_minor >= from_value_minor),
        CHECK (base_price_minor >= 0),
        CHECK (unit_step_minor > 0),
        CHECK (margin_bps >= 0 AND margin_bps <= 10000)
    )",
    "CREATE INDEX IF NOT EXISTS idx_sslabs_opt
     ON shipping_price_slabs(shop_id, shipping_option_id, sort_order) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS package_types (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        name TEXT NOT NULL,
        code TEXT NOT NULL,
        length_mm INTEGER NOT NULL,
        width_mm INTEGER NOT NULL,
        height_mm INTEGER NOT NULL,
        tare_weight_grams INTEGER NOT NULL DEFAULT 0,
        max_weight_grams INTEGER NOT NULL,
        max_l_plus_girth_mm INTEGER,
        is_reusable INTEGER NOT NULL DEFAULT 0,
        shipper_package_code TEXT,
        is_default INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (length_mm > 0 AND width_mm > 0 AND height_mm > 0),
        CHECK (tare_weight_grams >= 0),
        CHECK (max_weight_grams > 0),
        CHECK (is_reusable IN (0, 1)),
        CHECK (is_default IN (0, 1))
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_pkg_types_shop_code
     ON package_types(shop_id, code) WHERE deleted_at_ms IS NULL",
];

pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    let steps = build_steps(PRIMARY_DDL, SECONDARY_DDL);
    apply_versioned_migrations(store, MODULE_KEY, &steps, now_ms)
        .await
        .map(|_| ())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::test_sqlite::{owner_ctx, packer_ctx, storefront_ctx, SqliteTestStore};
    use futures::executor::block_on;
    use serde_json::json;
    use storeos_kernel::db::SqlStmt;
    use storeos_kernel::links::LinkRegistry;
    use storeos_kernel::rbac::{enforce_permission, strip_restricted_fields, FieldFilterPolicy};
    use storeos_kernel::types::{CustomerId, ShopId};
    use storeos_mod_common::register_core_module_links;

    #[test]
    fn fulfillment_migrations_and_rbac_constraints_work_cleanly() {
        let mut reg = LinkRegistry::new();
        register_core_module_links(&mut reg).expect("module links register cleanly");

        let store = SqliteTestStore::new();
        block_on(apply_migrations(&store, 1_000)).expect("first migrate");
        block_on(apply_migrations(&store, 2_000)).expect("idempotent migrate");

        for table in [
            "fulfillment_providers",
            "fulfillment_sets",
            "service_zones",
            "geo_zones",
            "shipping_profiles",
            "shipping_option_types",
            "shipping_options",
            "shipping_option_rules",
            "shipping_price_slabs",
            "package_types",
            "carrier_configs",
            "pickup_manifests",
            "fulfillments",
            "fulfillment_items",
            "fulfillment_labels",
            "fulfillment_parcels",
            "packing_slips",
            "shipment_tracking_events",
            "ndr_events",
            "cod_remittance_batches",
            "tracking_links",
            "scan_anomalies",
            "carrier_lane_slas",
        ] {
            assert!(store.table_exists(table), "expected table {table}");
        }

        let shop = ShopId::new();
        let bad_slab = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO shipping_price_slabs (id, shop_id, shipping_option_id, calc_basis, from_value_minor, to_value_minor, base_price_minor, per_unit_price_minor, unit_step_minor, margin_bps, fixed_margin_minor, sort_order, created_at_ms, updated_at_ms) VALUES ('s1', ?, 'so1', 'NET_WEIGHT', 1000, 500, 100, 0, 500, 0, 0, 1, 1, 1)",
            vec![shop.as_str().into()],
        )]));
        assert!(bad_slab.is_err(), "CHECK to_value >= from_value must hold");

        let packer = packer_ctx(shop.clone());
        let guest = storefront_ctx(shop.clone(), None);
        let cust = storefront_ctx(shop.clone(), Some(CustomerId::new()));
        let owner = owner_ctx(shop);

        assert!(enforce_permission(&guest, "store_shipping", "read").is_ok());
        assert!(enforce_permission(&guest, "store_ndr", "write").is_err());
        assert!(enforce_permission(&cust, "store_ndr", "write").is_ok());
        assert!(enforce_permission(&packer, "packing_slip", "create").is_ok());
        assert!(enforce_permission(&packer, "carrier_config", "read").is_err());
        assert!(enforce_permission(&owner, "carrier_config", "create").is_ok());

        let mut payload = json!({
            "awb_number": "DLV99112233",
            "bank_utr": "UTR9988776655",
            "crf_id": "CRF-2026-01",
            "freight_cost_minor": 4200,
            "carrier_cost_minor": 3900,
            "platform_fee_minor": 300,
            "api_key_sealed": "v2:enc",
            "sealed_webhook_secret": "v2:wh"
        });
        strip_restricted_fields(&packer.actor, &FieldFilterPolicy::default(), &[], &mut payload);
        assert!(payload.get("awb_number").is_some());
        for hidden in [
            "bank_utr",
            "crf_id",
            "freight_cost_minor",
            "carrier_cost_minor",
            "platform_fee_minor",
            "api_key_sealed",
            "sealed_webhook_secret",
        ] {
            assert!(payload.get(hidden).is_none(), "expected {hidden} redacted");
        }
    }
}
