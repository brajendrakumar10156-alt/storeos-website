#![allow(clippy::expect_used)]

use crate::inputs::{
    AdjustInventoryInput, CreateInventoryItemInput, CreateInventoryLevelInput,
    CreateReservationInput, InventoryItemFilter, StockMovementFilter,
};
use crate::migrations::apply_migrations;
use crate::models::{StockMovementKind, UnitScale};
use crate::service::InventoryService;
use crate::test_sqlite::RealSqliteStore;
use crate::validators::escape_like_query;
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::events::{DomainEvent, MemoryEventSink};
use storeos_kernel::types::{EngineError, LocationId, Paise, RequestContext, ShopId, VariantId};
use storeos_mod_common::testing::test_owner_ctx;
use storeos_stock_location::{CreateStockLocationInput, StockLocationService};

pub(crate) fn setup_store_with_location(
) -> (RealSqliteStore, MemoryEventSink, ShopId, RequestContext, LocationId) {
    let store = RealSqliteStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());
    block_on(storeos_stock_location::apply_migrations(&store, 1_000)).expect("loc ddl");
    block_on(apply_migrations(&store, 1_000)).expect("inv ddl");
    let loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "Mumbai Bhiwandi Hub".to_string(),
            is_default: Some(true),
            ..Default::default()
        },
        1_100,
    ))
    .expect("create location");
    (store, sink, shop, ctx, loc.id)
}

#[test]
fn migrations_sku_uniqueness_hs_code_metadata_secret_and_csv_work() {
    let (store, sink, _shop, ctx, _loc_id) = setup_store_with_location();
    block_on(apply_migrations(&store, 2_000)).expect("idempotent migrations");

    let mut items = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            sku: " kurta-blk-l ".to_string(),
            unit_scale: UnitScale::MilliKg,
            hs_code: Some("6204.43".to_string()),
            origin_country: Some("in".to_string()),
            supplier_cost_minor: Some(Paise(45_000)),
            title: Some("=CMD('calc') Cotton Kurta".to_string()),
            ..Default::default()
        }],
        2_000,
    ))
    .expect("create item");
    assert_eq!(items.len(), 1);
    let item = items.pop().expect("one item");
    assert_eq!(item.sku, "KURTA-BLK-L");
    assert_eq!(item.origin_country.as_deref(), Some("IN"));
    assert_eq!(item.hs_code.as_deref(), Some("6204.43"));

    // Duplicate case-insensitive SKU rejected
    let dup = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            sku: "KURTA-BLK-L".to_string(),
            ..Default::default()
        }],
        2_100,
    ));
    assert!(matches!(dup, Err(EngineError::Conflict { .. })));

    // Secret metadata & invalid HS code blocked
    let mut bad_meta = Map::new();
    bad_meta.insert("api_key".to_string(), Value::String("secret123".to_string()));
    let blocked_secret = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            sku: "SAFE-2".to_string(),
            metadata: Some(bad_meta),
            ..Default::default()
        }],
        2_100,
    ));
    assert!(blocked_secret.is_err());

    let bad_hs = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            sku: "BAD-HS".to_string(),
            hs_code: Some("ABC12".to_string()),
            ..Default::default()
        }],
        2_100,
    ));
    assert!(matches!(
        bad_hs,
        Err(EngineError::Validation { code: "INVALID_HS_CODE", .. })
    ));

    // LIKE wildcard escaping + formula-safe CSV export
    assert_eq!(escape_like_query("100%_off\\"), "100\\%\\_off\\\\");
    let listed = block_on(InventoryService::list_and_count_inventory_items(
        &store,
        &ctx,
        &InventoryItemFilter {
            q: Some("kurta".to_string()),
            ..Default::default()
        },
    ))
    .expect("list");
    assert_eq!(listed.count, 1);
    let csv = InventoryService::export_items_csv(&listed.items);
    assert!(csv.contains("'=CMD('calc') Cotton Kurta"));
    let xlsx = InventoryService::export_items_xlsx(&listed.items).expect("inventory xlsx");
    assert!(xlsx.starts_with(b"PK\x03\x04"));
}

#[test]
fn levels_location_check_negative_guard_delete_guard_and_stock_low_event() {
    let (store, sink, shop, ctx, loc_id) = setup_store_with_location();
    let variant_id = VariantId::new();
    let item = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            variant_id: Some(variant_id.clone()),
            sku: "TEE-WHITE-M".to_string(),
            low_stock_threshold: 5,
            supplier_cost_minor: Some(Paise(15_000)),
            ..Default::default()
        }],
        2_000,
    ))
    .expect("item")
    .pop()
    .expect("one");

    // Cross-crate stock_locations guard rejects phantom LocationId
    let bad_lvl = block_on(InventoryService::create_inventory_levels(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryLevelInput {
            inventory_item_id: item.id.clone(),
            location_id: LocationId::new(),
            stocked_quantity: 10,
            incoming_quantity: 0,
            unavailable_quantity: 0,
            allow_backorder_default: false,
            metadata: None,
        }],
        2_100,
    ));
    assert!(matches!(bad_lvl, Err(EngineError::NotFound { .. })));

    let lvl = block_on(InventoryService::create_inventory_levels(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryLevelInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            stocked_quantity: 10,
            incoming_quantity: 4,
            unavailable_quantity: 1,
            allow_backorder_default: false,
            metadata: None,
        }],
        2_100,
    ))
    .expect("level")
    .pop()
    .expect("lvl");
    assert_eq!(lvl.available_quantity, 9);

    // Negative below commitments blocked unless force_allow_negative
    let bad_adj = block_on(InventoryService::adjust_inventory(
        &store,
        &sink,
        &ctx,
        AdjustInventoryInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            delta: -20,
            expected_version: Some(lvl.version),
            force_allow_negative: false,
            reason: None,
            reference_id: None,
        },
        2_200,
    ));
    assert!(matches!(bad_adj, Err(EngineError::Conflict { .. })));

    // Reserve 5 units -> available drops 9 -> 4 (<= threshold 5), emits StockLow
    let res = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![CreateReservationInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            order_id: None,
            cart_id: None,
            line_item_id: Some("line_1".to_string()),
            idempotency_key: None,
            quantity: 5,
            allow_backorder: false,
            is_allocated: false,
            expected_version: Some(lvl.version),
            ttl_ms: None,
            description: None,
            external_id: None,
            metadata: None,
        }],
        2_300,
    ))
    .expect("reserve 5");

    assert!(sink.events.borrow().iter().any(|e| matches!(
        &e.event,
        DomainEvent::StockLow { shop_id: s, variant_id: v, qty_remaining: 4 }
        if *s == shop && *v == variant_id
    )));

    // Cannot delete item or level while active reservation exists
    assert!(matches!(
        block_on(InventoryService::soft_delete_inventory_items(
            &store,
            &sink,
            &ctx,
            std::slice::from_ref(&item.id),
            2_400
        )),
        Err(EngineError::Conflict { .. })
    ));
    assert!(matches!(
        block_on(InventoryService::delete_inventory_level(
            &store,
            &sink,
            &ctx,
            &item.id,
            &loc_id,
            2_400
        )),
        Err(EngineError::Conflict { .. })
    ));

    // Release unblocks delete + movement ledger tracks operations
    let res_id = res.first().expect("reservation").id.clone();
    block_on(InventoryService::release_reservations(
        &store,
        &sink,
        &ctx,
        &[res_id],
        2_500,
    ))
    .expect("release");
    let moves = block_on(InventoryService::list_stock_movements(
        &store,
        &ctx,
        &StockMovementFilter {
            inventory_item_id: Some(item.id.clone()),
            ..Default::default()
        },
    ))
    .expect("movements");
    assert_eq!(moves.len(), 2);
    assert_eq!(
        moves.first().expect("latest move").movement_kind,
        StockMovementKind::Release
    );

    let del_cnt = block_on(InventoryService::soft_delete_inventory_items(
        &store,
        &sink,
        &ctx,
        std::slice::from_ref(&item.id),
        2_600,
    ))
    .expect("soft delete now succeeds");
    assert_eq!(del_cnt, 1);

    let restored = block_on(InventoryService::restore_inventory_item(
        &store,
        &sink,
        &ctx,
        &item.id,
        2_700,
    ))
    .expect("restore");
    assert!(restored.deleted_at_ms.is_none());
}
