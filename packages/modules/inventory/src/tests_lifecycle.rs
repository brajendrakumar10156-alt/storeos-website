#![allow(clippy::expect_used)]

use crate::inputs::{
    CreateInventoryItemInput, CreateInventoryLevelInput, CreateReservationInput, ReservationFilter,
    TransferStockInput, UpdateReservationInput,
};
use crate::migrations::apply_migrations;
use crate::models::ReservationStatus;
use crate::service::InventoryService;
use crate::test_sqlite::RealSqliteStore;
use futures::executor::block_on;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{EngineError, LocationId, OrderId, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn occ_double_spend_ttl_reaper_fulfill_and_transfer_work() {
    let store = RealSqliteStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop);
    block_on(apply_migrations(&store, 1_000)).expect("ddl");

    let item = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            sku: "PERFUME-50ML".to_string(),
            ..Default::default()
        }],
        1_100,
    ))
    .expect("item")
    .pop()
    .expect("one");
    let loc_mumbai = LocationId::new();
    let loc_delhi = LocationId::new();

    let lvl_m = block_on(InventoryService::create_inventory_levels(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryLevelInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_mumbai.clone(),
            stocked_quantity: 10,
            incoming_quantity: 0,
            unavailable_quantity: 0,
            allow_backorder_default: false,
            metadata: None,
        }],
        1_200,
    ))
    .expect("lvl")
    .pop()
    .expect("one");

    // Worker 1 reserves 4 with TTL 5_000ms (expires at 6_200)
    let hold1 = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![CreateReservationInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_mumbai.clone(),
            order_id: None,
            cart_id: None,
            line_item_id: None,
            idempotency_key: None,
            quantity: 4,
            allow_backorder: false,
            is_allocated: false,
            expected_version: Some(lvl_m.version),
            ttl_ms: Some(5_000),
            description: None,
            external_id: None,
            metadata: None,
        }],
        1_200,
    ))
    .expect("hold1")
    .pop()
    .expect("one");

    // Stale expected_version rejected on second reserve
    let stale = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![CreateReservationInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_mumbai.clone(),
            order_id: None,
            cart_id: None,
            line_item_id: None,
            idempotency_key: None,
            quantity: 2,
            allow_backorder: false,
            is_allocated: false,
            expected_version: Some(lvl_m.version),
            ttl_ms: None,
            description: None,
            external_id: None,
            metadata: None,
        }],
        1_300,
    ));
    assert!(matches!(stale, Err(EngineError::Conflict { .. })));

    // Reap expired at t=7_000 restores available to 10
    let reaped = block_on(InventoryService::reap_expired_reservations(
        &store,
        &sink,
        &ctx,
        50,
        7_000,
    ))
    .expect("reap");
    assert_eq!(reaped, 1);
    assert_eq!(
        block_on(InventoryService::retrieve_available_quantity(
            &store,
            &ctx,
            &item.id,
            std::slice::from_ref(&loc_mumbai)
        ))
        .expect("avail 10"),
        10
    );

    let hist = block_on(InventoryService::list_and_count_reservations(
        &store,
        &ctx,
        &ReservationFilter {
            ids: Some(vec![hold1.id]),
            include_expired: true,
            ..Default::default()
        },
        7_000,
    ))
    .expect("history");
    assert_eq!(
        hist.items.first().expect("hist item").status,
        ReservationStatus::Expired
    );

    // Reserve 3, bump to 5 via update_reservation, then fulfill (stocked: 10 -> 5, available stays 5)
    let active = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![CreateReservationInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_mumbai.clone(),
            order_id: Some(OrderId::new()),
            cart_id: None,
            line_item_id: None,
            idempotency_key: None,
            quantity: 3,
            allow_backorder: false,
            is_allocated: false,
            expected_version: None,
            ttl_ms: None,
            description: None,
            external_id: None,
            metadata: None,
        }],
        7_100,
    ))
    .expect("reserve 3")
    .pop()
    .expect("one");

    let bumped = block_on(InventoryService::update_reservation(
        &store,
        &sink,
        &ctx,
        UpdateReservationInput {
            id: active.id,
            expected_version: active.version,
            location_id: None,
            quantity: Some(5),
            allow_backorder: None,
            line_item_id: None,
            description: None,
            expires_at_ms: None,
            metadata: None,
        },
        7_200,
    ))
    .expect("bump to 5");
    assert_eq!(bumped.quantity, 5);

    let fulfilled = block_on(InventoryService::fulfill_reservations(
        &store,
        &sink,
        &ctx,
        &[bumped.id],
        7_300,
    ))
    .expect("fulfill");
    assert_eq!(fulfilled, 1);

    let after_avail = block_on(InventoryService::retrieve_available_quantity(
        &store,
        &ctx,
        &item.id,
        std::slice::from_ref(&loc_mumbai),
    ))
    .expect("avail 5");
    assert_eq!(after_avail, 5);

    // Transfer 2 from Mumbai to new Delhi godown
    let loaded = block_on(InventoryService::retrieve_inventory_item(
        &store, &ctx, &item.id, true,
    ))
    .expect("loaded");
    let (m_after, d_after) = block_on(InventoryService::transfer_stock(
        &store,
        &sink,
        &ctx,
        TransferStockInput {
            inventory_item_id: item.id.clone(),
            from_location_id: loc_mumbai.clone(),
            to_location_id: loc_delhi.clone(),
            quantity: 2,
            from_expected_version: loaded
                .location_levels
                .first()
                .expect("mumbai level")
                .version,
            reason: Some("Rebalance North hub".to_string()),
        },
        7_400,
    ))
    .expect("transfer");
    assert_eq!(m_after.available_quantity, 3);
    assert_eq!(d_after.available_quantity, 2);

    // Option A sibling hooks: attach_order_to_reservation + restock_returned_inventory
    let mut res_bind_input = CreateReservationInput {
        inventory_item_id: item.id.clone(),
        location_id: loc_mumbai.clone(),
        order_id: None,
        cart_id: None,
        line_item_id: None,
        idempotency_key: None,
        quantity: 1,
        allow_backorder: false,
        is_allocated: false,
        expected_version: Some(m_after.version),
        ttl_ms: Some(30_000),
        description: None,
        external_id: None,
        metadata: None,
    };
    res_bind_input.order_id = None;
    let open_hold = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![res_bind_input],
        7_500,
    ))
    .expect("open hold")
    .pop()
    .expect("one hold");
    let ord_1 = OrderId::new();
    let ord_2 = OrderId::new();
    let attached = block_on(InventoryService::attach_order_to_reservation(
        &store,
        &sink,
        &ctx,
        &open_hold.id,
        open_hold.version,
        &ord_1,
        7_550,
    ))
    .expect("attach order to reservation");
    assert_eq!(attached.order_id, Some(ord_1));

    let hijack = block_on(InventoryService::attach_order_to_reservation(
        &store,
        &sink,
        &ctx,
        &attached.id,
        attached.version,
        &ord_2,
        7_560,
    ));
    assert!(matches!(hijack, Err(EngineError::Conflict { .. })));

    let restocked = block_on(InventoryService::restock_returned_inventory(
        &store,
        &sink,
        &ctx,
        crate::inputs::AdjustInventoryInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_delhi,
            delta: 3,
            expected_version: Some(d_after.version),
            force_allow_negative: false,
            reason: Some("Customer QC passed return".to_string()),
            reference_id: Some("ret_01".to_string()),
        },
        7_600,
    ))
    .expect("restock returned inventory");
    assert_eq!(restocked.stocked_quantity, 5);
}
