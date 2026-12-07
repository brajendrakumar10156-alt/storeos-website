//! Core real-SQLite (`rusqlite`) tests for `storeos-stock-location`:
//! Embedded India pincode bit-tree, Mod-36 GSTIN, secret/PCI metadata blocks,
//! 1:1 partial-unique address guard, OCC race & upsert, default delete guard, & fulfillment links.

#![allow(clippy::expect_used)]

use crate::test_sqlite::{owner_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore};
use crate::{
    apply_migrations, bands_are_strictly_sorted_disjoint, bit_tree_memory_bytes,
    lookup_india_pincode, CreateStockLocationInput, LocationKind, PincodeZone,
    StockLocationAddressInput, StockLocationService, UpdateStockLocationInput,
    UpsertStockLocationInput, SCHEMA_VERSION,
};
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{EngineError, ShopId, UlidId};

#[test]
fn migrations_and_pincode_tree_cover_india_edges_and_disjoint_invariant() {
    let store = SqliteTestStore::new();
    assert_eq!(SCHEMA_VERSION, 2);
    block_on(apply_migrations(&store, 1_000)).expect("migrations");
    assert!(store.table_exists("stock_locations"));
    assert!(store.table_exists("stock_location_geofences"));
    assert!(store.table_exists("stock_location_holidays"));
    assert!(bit_tree_memory_bytes() < 120 * 1024);
    assert!(bands_are_strictly_sorted_disjoint());

    assert_eq!(lookup_india_pincode("362520", &[]).expect("Diu").state_code, "26");
    assert_eq!(lookup_india_pincode("160055", &[]).expect("Mohali").state_code, "03");
    assert_eq!(lookup_india_pincode("160017", &[]).expect("Chandigarh").state_code, "04");
    assert_eq!(lookup_india_pincode("201301", &[]).expect("Noida").state_code, "09");
    assert_eq!(lookup_india_pincode("900001", &[]).expect("APS").state_code, "97");
    assert!(!lookup_india_pincode("194101", &[]).expect("Ladakh").cod_allowed);

    let lakshadweep = lookup_india_pincode("682555", &[]).expect("Lakshadweep");
    assert_eq!(lakshadweep.zone, PincodeZone::RemoteIsland);
    assert!(!lakshadweep.cod_allowed);

    let blocked = lookup_india_pincode("560001", &["560001".to_string()]).expect("BLR");
    assert!(!blocked.cod_allowed);
    assert_eq!(blocked.state_code, "29");

    assert!(lookup_india_pincode("000000", &[]).is_err());
    assert!(lookup_india_pincode("56001", &[]).is_err());
}

#[test]
fn gstin_mod36_and_metadata_secret_pci_guards_fail_closed() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let ctx = owner_ctx(ShopId::new());

    let bad_gst = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "BLR Hub".to_string(),
            gstin_branch: Some("29ABCDE1234F1Z9".to_string()),
            ..Default::default()
        },
        2_000,
    ));
    assert!(matches!(bad_gst, Err(EngineError::Validation { code: "INVALID_GSTIN_CHECKSUM", .. })));

    let mut secret_meta = Map::new();
    secret_meta.insert("api_key".to_string(), Value::String("secret123".to_string()));
    let meta_err = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "BLR Hub".to_string(),
            metadata: secret_meta,
            ..Default::default()
        },
        2_000,
    ));
    assert!(matches!(meta_err, Err(EngineError::Validation { code: "LOCATION_METADATA_SECRET_FORBIDDEN", .. })));

    let ok = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "BLR Valid Hub".to_string(),
            gstin_branch: Some("29ABCDE1234F1ZW".to_string()),
            address: Some(StockLocationAddressInput {
                address_1: "100ft Rd".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560001".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        2_000,
    ))
    .expect("valid hub");
    assert_eq!(ok.origin_state_code.as_deref(), Some("29"));
    assert_eq!(ok.address.as_ref().and_then(|a| a.gst_state_code.as_deref()), Some("29"));
}

#[test]
fn partial_unique_address_occ_race_and_upsert_work() {
    let inner = SqliteTestStore::new();
    block_on(apply_migrations(&inner, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());

    let main_hub = block_on(StockLocationService::create_stock_location(
        &inner,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "Main Hub".to_string(),
            origin_state_code: Some("29".to_string()),
            address: Some(StockLocationAddressInput {
                address_1: "Plot 42, Indiranagar".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560001".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        2_000,
    ))
    .expect("main hub");
    let shared_addr_id = main_hub.address_id.clone().expect("address id");

    // 1. Existing address already bound -> Conflict
    let reuse_err = block_on(StockLocationService::create_stock_location(
        &inner,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "Second Hub".to_string(),
            address: Some(StockLocationAddressInput {
                id: Some(shared_addr_id),
                address_1: "MG Rd".to_string(),
                country_code: "IN".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        },
        3_000,
    ));
    assert!(matches!(reuse_err, Err(EngineError::Conflict { .. })));

    // 2. Concurrent race (`version` bumped before commit) fails closed
    let race_store = RaceSqlStore::new(inner);
    race_store.arm_once(SqlStmt::new(
        "UPDATE stock_locations SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&main_hub.id).into()],
    ));
    let race_err = block_on(StockLocationService::update_stock_location(
        &race_store,
        &sink,
        &ctx,
        &main_hub.id,
        UpdateStockLocationInput {
            expected_version: Some(1),
            dispatch_cutoff_hour_ist: Some(15),
            ..Default::default()
        },
        4_000,
    ));
    assert!(matches!(race_err, Err(EngineError::Conflict { .. })));

    // 3. Upsert updates existing (at version 2) + creates new
    let upserted = block_on(StockLocationService::upsert_stock_locations(
        &race_store.inner,
        &sink,
        &ctx,
        vec![
            UpsertStockLocationInput {
                id: None,
                name: "Dark Store South".to_string(),
                location_kind: Some(LocationKind::DarkStore),
                ..Default::default()
            },
            UpsertStockLocationInput {
                id: Some(main_hub.id),
                name: "Main Hub Revised".to_string(),
                is_default: Some(true),
                expected_version: Some(2),
                ..Default::default()
            },
        ],
        5_000,
    ))
    .expect("upsert");
    assert_eq!(upserted.len(), 2);
}

#[test]
fn default_delete_protection_fulfillment_links_and_restore_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    block_on(storeos_store::apply_migrations(&store, 1_000)).expect("store ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());

    let def_hub = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "Default Hub".to_string(),
            is_default: Some(false),
            origin_state_code: Some("29".to_string()),
            ..Default::default()
        },
        1_500,
    ))
    .expect("def hub");
    let extra_hub = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "Temp Hub".to_string(),
            origin_state_code: Some("27".to_string()),
            address: Some(StockLocationAddressInput {
                address_1: "Andheri East".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("400001".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_600,
    ))
    .expect("extra hub");

    // 1. Blocked when Store.default_location_id points to target
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO stores (id, name, slug, default_location_id, version, created_at_ms, updated_at_ms)
         VALUES (?, 'Demo Store', 'demo-store', ?, 1, 1000, 1000)",
        vec![(&shop).into(), (&def_hub.id).into()],
    )]))
    .expect("seed store default");
    assert!(matches!(
        block_on(StockLocationService::soft_delete_stock_locations(
            &store, &sink, &ctx, std::slice::from_ref(&def_hub.id), 6_000,
        )),
        Err(EngineError::Conflict { .. })
    ));

    // 2. Link & unlink fulfillment sets
    let fset_id = UlidId::new();
    block_on(StockLocationService::link_fulfillment_sets(
        &store, &sink, &ctx, &extra_hub.id, std::slice::from_ref(&fset_id), 6_500,
    ))
    .expect("link fset");
    let linked = block_on(StockLocationService::retrieve_stock_location(
        &store, &ctx, &extra_hub.id, false, false,
    ))
    .expect("fetch linked");
    assert_eq!(linked.fulfillment_set_ids, vec![fset_id.clone()]);

    block_on(StockLocationService::unlink_fulfillment_sets(
        &store, &sink, &ctx, &extra_hub.id, &[fset_id], 6_600,
    ))
    .expect("unlink fset");

    // 3. Soft-delete non-default cascades & emits outbox, then restores cleanly
    let deleted = block_on(StockLocationService::soft_delete_stock_locations(
        &store, &sink, &ctx, std::slice::from_ref(&extra_hub.id), 7_000,
    ))
    .expect("soft delete");
    assert_eq!(deleted, vec![extra_hub.id.clone()]);

    let restored = block_on(StockLocationService::restore_stock_locations(
        &store, &sink, &ctx, std::slice::from_ref(&extra_hub.id), 8_000,
    ))
    .expect("restore");
    assert_eq!(restored, vec![extra_hub.id]);
}
