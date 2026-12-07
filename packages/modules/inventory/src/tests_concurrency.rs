#![allow(clippy::expect_used)]

use crate::inputs::{
    CreateInventoryItemInput, CreateInventoryLevelInput, CreateReservationInput,
};
use crate::migrations::apply_migrations;
use crate::service::InventoryService;
use crate::test_sqlite::RealSqliteStore;
use crate::validators::canonicalize_item_lock_keys;
use futures::executor::block_on;
use std::rc::Rc;
use storeos_kernel::events::{DomainEvent, MemoryEventSink};
use storeos_kernel::locking::{LinearizableLock, MemoryLockStore};
use storeos_kernel::types::{EngineError, LinearizableKey, LocationId, OrderId, ShopId};
use storeos_locking::LockCoordinator;
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn deadlock_free_lock_coordinator_idempotency_and_batch_atomicity_work() {
    let store = RealSqliteStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());
    block_on(apply_migrations(&store, 1_000)).expect("ddl");

    let items = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![
            CreateInventoryItemInput {
                sku: "SKU-A".to_string(),
                ..Default::default()
            },
            CreateInventoryItemInput {
                sku: "SKU-B".to_string(),
                ..Default::default()
            },
        ],
        1_100,
    ))
    .expect("items");
    let item_a = items.first().expect("item A").id.clone();
    let item_b = items.get(1).expect("item B").id.clone();
    let loc = LocationId::new();

    block_on(InventoryService::create_inventory_levels(
        &store,
        &sink,
        &ctx,
        vec![
            CreateInventoryLevelInput {
                inventory_item_id: item_a.clone(),
                location_id: loc.clone(),
                stocked_quantity: 5,
                incoming_quantity: 0,
                unavailable_quantity: 0,
                allow_backorder_default: false,
                metadata: None,
            },
            CreateInventoryLevelInput {
                inventory_item_id: item_b.clone(),
                location_id: loc.clone(),
                stocked_quantity: 1,
                incoming_quantity: 0,
                unavailable_quantity: 0,
                allow_backorder_default: false,
                metadata: None,
            },
        ],
        1_200,
    ))
    .expect("levels");

    let k1 = canonicalize_item_lock_keys(&shop, &[item_b.clone(), item_a.clone(), item_b.clone()])
        .expect("k1");
    let k2 = canonicalize_item_lock_keys(&shop, &[item_a.clone(), item_b.clone()]).expect("k2");
    assert_eq!(k1, k2);

    // Multi-line batch atomicity: if SKU-B fails (want 3, have 1), SKU-A hold (2) rolls back cleanly
    let mem_locks = Rc::new(MemoryLockStore::new());
    let coord = LockCoordinator::new(mem_locks.clone());
    let fail_batch = block_on(InventoryService::create_reservations_locked(
        &store,
        &sink,
        &coord,
        &ctx,
        vec![
            CreateReservationInput {
                inventory_item_id: item_a.clone(),
                location_id: loc.clone(),
                order_id: Some(OrderId::new()),
                cart_id: None,
                line_item_id: Some("l1".to_string()),
                idempotency_key: Some("idem-partial-fail".to_string()),
                quantity: 2,
                allow_backorder: false,
                is_allocated: false,
                expected_version: None,
                ttl_ms: None,
                description: None,
                external_id: None,
                metadata: None,
            },
            CreateReservationInput {
                inventory_item_id: item_b.clone(),
                location_id: loc.clone(),
                order_id: None,
                cart_id: None,
                line_item_id: Some("l2".to_string()),
                idempotency_key: None,
                quantity: 3,
                allow_backorder: false,
                is_allocated: false,
                expected_version: None,
                ttl_ms: None,
                description: None,
                external_id: None,
                metadata: None,
            },
        ],
        30,
        1_300,
    ));
    assert!(matches!(fail_batch, Err(EngineError::Conflict { .. })));

    let avail_a = block_on(InventoryService::retrieve_available_quantity(
        &store,
        &ctx,
        &item_a,
        std::slice::from_ref(&loc),
    ))
    .expect("avail A");
    assert_eq!(avail_a, 5);

    // Pre-acquired busy lock for item_a rejects concurrent worker
    let held_key = LinearizableKey::InventoryReserve {
        shop_id: shop,
        item_id: item_a.clone(),
    }
    .to_scoped_key()
    .expect("scoped");
    let _owner = block_on(mem_locks.acquire_lock(&held_key, 30))
        .expect("acquire")
        .expect("lease");
    let busy = block_on(InventoryService::create_reservations_locked(
        &store,
        &sink,
        &coord,
        &ctx,
        vec![CreateReservationInput {
            inventory_item_id: item_a.clone(),
            location_id: loc.clone(),
            order_id: None,
            cart_id: None,
            line_item_id: None,
            idempotency_key: None,
            quantity: 1,
            allow_backorder: false,
            is_allocated: false,
            expected_version: None,
            ttl_ms: None,
            description: None,
            external_id: None,
            metadata: None,
        }],
        30,
        1_350,
    ));
    assert!(matches!(busy, Err(EngineError::Conflict { .. })));

    // Exact idempotency replay succeeds once without double-reserving
    let oid = OrderId::new();
    let req = CreateReservationInput {
        inventory_item_id: item_a.clone(),
        location_id: loc.clone(),
        order_id: Some(oid.clone()),
        cart_id: None,
        line_item_id: None,
        idempotency_key: Some("idem-ok-1".to_string()),
        quantity: 2,
        allow_backorder: false,
        is_allocated: true,
        expected_version: None,
        ttl_ms: None,
        description: None,
        external_id: None,
        metadata: None,
    };
    let first = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![req.clone()],
        1_400,
    ))
    .expect("first");
    let second = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![req],
        1_410,
    ))
    .expect("replay");
    assert_eq!(
        first.first().expect("first res").id,
        second.first().expect("second res").id
    );
    assert_eq!(
        block_on(InventoryService::retrieve_available_quantity(
            &store,
            &ctx,
            &item_a,
            std::slice::from_ref(&loc)
        ))
        .expect("avail after idem"),
        3
    );
    assert!(sink.events.borrow().iter().any(|e| matches!(
        &e.event,
        DomainEvent::InventoryReserved { order_id, .. } if *order_id == oid
    )));

    // Reusing idem key with changed payload rejected
    let mismatch = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &ctx,
        vec![CreateReservationInput {
            inventory_item_id: item_a,
            location_id: loc,
            order_id: Some(oid),
            cart_id: None,
            line_item_id: None,
            idempotency_key: Some("idem-ok-1".to_string()),
            quantity: 4,
            allow_backorder: false,
            is_allocated: true,
            expected_version: None,
            ttl_ms: None,
            description: None,
            external_id: None,
            metadata: None,
        }],
        1_420,
    ));
    assert!(matches!(mismatch, Err(EngineError::Conflict { .. })));
}
