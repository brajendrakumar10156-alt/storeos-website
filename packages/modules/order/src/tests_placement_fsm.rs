//! Real SQLite TDD tests for Cart-to-Order placement, `StoreSequenceService` `ORD-...`,
//! Payment/Inventory sibling hooks, VerifiedServerAmount, strict login gate, DraftOrders,
//! Scan-to-Pack, and `RaceSqlStore` OCC contention (`storeos-order`).
#![allow(clippy::expect_used)]

use crate::inputs::{CreateDraftOrderInput, PlaceOrderFromCartInput, ScanToPackInput};
use crate::models::{OrderOrigin, OrderPaymentMode, OrderStatus};
use crate::service::OrderModuleService;
use crate::test_sqlite::{
    build_ready_customer_cart, owner_ctx, place_prepaid_order_fixture, sample_cart_line,
    sample_draft_addr, sample_draft_line, setup_full_db, storefront_ctx, RaceSqlStore,
};
use futures::executor::block_on;
use serde_json::Map;
use storeos_inventory::inputs::{
    CreateInventoryItemInput, CreateInventoryLevelInput, CreateReservationInput,
};
use storeos_inventory::queries::InventoryQueries;
use storeos_inventory::InventoryService;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, LocationId, Paise};
use storeos_payment::models::CreatePaymentCollectionInput;
use storeos_payment::repository::PaymentRepository;
use storeos_payment::PaymentModuleService;

#[test]
fn tdd_cart_to_order_with_sequence_payment_inventory_hooks_and_idempotency() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let cust_ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));

    let cart = build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust.clone(),
        "400001",
        vec![sample_cart_line("Silk Kurta", 2, 100_000, None)],
        5_000,
        10_000,
    );

    // Provision PaymentCollection & Inventory Reservation hook targets
    let pay_col = block_on(PaymentModuleService::create_payment_collection(
        &store,
        &sink,
        &owner,
        CreatePaymentCollectionInput {
            order_id: None,
            region_id: None,
            currency_code: CurrencyCode::INR,
            amount_minor: Paise(cart.totals.total_minor),
            metadata: Map::new(),
        },
        10_010,
    ))
    .expect("create payment collection");

    let inv_item = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &owner,
        vec![CreateInventoryItemInput {
            sku: "SKU-KURTA-99".to_string(),
            ..Default::default()
        }],
        10_015,
    ))
    .expect("inv item")
    .pop()
    .expect("one item");
    let loc_id = LocationId::new();
    let lvl = block_on(InventoryService::create_inventory_levels(
        &store,
        &sink,
        &owner,
        vec![CreateInventoryLevelInput {
            inventory_item_id: inv_item.id.clone(),
            location_id: loc_id.clone(),
            stocked_quantity: 10,
            incoming_quantity: 0,
            unavailable_quantity: 0,
            allow_backorder_default: false,
            metadata: Map::new().into(),
        }],
        10_020,
    ))
    .expect("inv level")
    .pop()
    .expect("one level");
    let res = block_on(InventoryService::create_reservations(
        &store,
        &sink,
        &owner,
        vec![CreateReservationInput {
            inventory_item_id: inv_item.id,
            location_id: loc_id,
            order_id: None,
            cart_id: Some(cart.cart.id.clone()),
            line_item_id: None,
            idempotency_key: None,
            quantity: 2,
            allow_backorder: false,
            is_allocated: false,
            expected_version: Some(lvl.version),
            ttl_ms: Some(60_000),
            description: None,
            external_id: None,
            metadata: None,
        }],
        10_025,
    ))
    .expect("reserve")
    .pop()
    .expect("one reservation");

    // Note: Guest actor is blocked from placing orders under default strict login policy
    let guest_ctx = storefront_ctx(shop_id.clone(), None);
    let guest_err = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &guest_ctx,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(),
            expected_cart_version: cart.cart.version,
            ..Default::default()
        },
        None,
        10_030,
    ));
    assert!(matches!(guest_err, Err(EngineError::Forbidden { .. })));

    // Anti-tampering: spoofed client total is rejected cleanly & cart lock released
    let tamper_err = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(),
            expected_cart_version: cart.cart.version,
            payment_mode: OrderPaymentMode::Prepaid,
            payment_covered_minor: Some(cart.totals.total_minor),
            client_submitted_total_minor: Some(1_000),
            ..Default::default()
        },
        None,
        10_035,
    ));
    assert!(matches!(
        tamper_err,
        Err(EngineError::Validation {
            code: "ORDER_TOTAL_TAMPERED",
            ..
        })
    ));

    // Place order cleanly via owner/orchestration context with payment & inventory hooks
    let grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &owner,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(),
            expected_cart_version: cart.cart.version,
            payment_mode: OrderPaymentMode::Prepaid,
            payment_collection_id: Some(pay_col.id.clone()),
            payment_covered_minor: Some(cart.totals.total_minor),
            reservation_ids: vec![(res.id.clone(), res.version)],
            ..Default::default()
        },
        None,
        10_050,
    ))
    .expect("place prepaid order");
    let ord = grp.orders.first().expect("single order");
    assert!(ord.order.display_id.starts_with("ORD-BDM-"));
    assert_eq!(ord.summary.current_order_total_minor, cart.totals.total_minor);
    assert!(sink
        .events
        .borrow()
        .iter()
        .any(|e| matches!(e, DomainEvent::OrderGroupCreated { .. })));

    // Sibling hooks bound order_id onto payment_collections and reservation_items!
    let updated_col = block_on(PaymentRepository::find_collection_by_id(
        &store,
        &shop_id,
        &pay_col.id,
    ))
    .expect("col q")
    .expect("col exists");
    assert_eq!(updated_col.order_id, Some(ord.order.id.clone()));

    let updated_res = block_on(InventoryQueries::find_reservation_by_id(
        &store,
        &shop_id,
        &res.id,
    ))
    .expect("res query")
    .expect("res exists");
    assert_eq!(updated_res.order_id, Some(ord.order.id.clone()));

    // Idempotent retry on same cart returns existing OrderGroup with zero duplicate orders
    let replay = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id,
            expected_cart_version: cart.cart.version,
            ..Default::default()
        },
        None,
        10_060,
    ))
    .expect("idempotent replay");
    assert_eq!(replay.group.id, grp.group.id);
}

#[test]
fn tdd_draft_order_expire_scan_to_pack_lock_and_occ_race() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());

    let draft = block_on(OrderModuleService::create_draft_order(
        &store,
        &sink,
        &owner,
        CreateDraftOrderInput {
            origin: OrderOrigin::Draft,
            currency_code: CurrencyCode::INR,
            region_id: None,
            sales_channel_id: None,
            seller_id: None,
            customer_id: Some(CustomerId::new()),
            company_id: None,
            email: Some("vip@enterprise.in".to_string()),
            phone: Some("+919800001122".to_string()),
            sequence_code: None,
            custom_display_id: None,
            payment_mode: OrderPaymentMode::ContactSeller,
            pay_link_token: Some("pay_link_tok_4455".to_string()),
            po_number: None,
            po_date_ms: None,
            ship_until_ms: None,
            expires_at_ms: Some(15_000),
            shipping_address: Some(sample_draft_addr("560001", "+919800001122")),
            billing_address: None,
            items: vec![sample_draft_line("Custom Server Rack", 250_000, 1, 150_000)],
            shipping_methods: Vec::new(),
            customer_notes: None,
            internal_note: None,
            metadata: Map::new(),
        },
        10_000,
    ))
    .expect("create draft order");
    assert!(draft.order.is_draft);
    assert_eq!(draft.order.status, OrderStatus::Draft);
    assert_eq!(draft.order.margin_minor, 100_000);

    let pending = block_on(OrderModuleService::convert_draft_to_order(
        &store,
        &sink,
        &owner,
        &draft.order.id,
        draft.order.version,
        10_500,
    ))
    .expect("convert draft");
    assert!(!pending.order.is_draft);
    assert_eq!(pending.order.status, OrderStatus::Pending);

    // Expire unconfirmed order after expires_at_ms passes
    let expired_ids = block_on(OrderModuleService::expire_stale_unconfirmed_orders(
        &store, &sink, &owner, 16_000,
    ))
    .expect("expire unconfirmed");
    assert_eq!(expired_ids, vec![pending.order.id]);

    // Scan-to-Pack on a normal order + lock guard + RaceSqlStore OCC check
    let grp = place_prepaid_order_fixture(&store, &sink, &shop_id, CustomerId::new(), 60_000, 2, 20_000);
    let ord = grp.orders.first().expect("ord");
    let oi_id = ord.items.first().expect("item").order_item_id.clone();

    let bad_bc = block_on(OrderModuleService::scan_to_pack_verify_occ(
        &store,
        &sink,
        &owner,
        ScanToPackInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            order_item_id: oi_id.clone(),
            expected_barcode: "8901234567890".to_string(),
            scanned_barcode: "WRONG-BC".to_string(),
            pack_weight_grams: 500,
            packed_qty_delta: 2,
            pack_photo_b2_key: None,
            serial_imei: None,
        },
        20_100,
    ));
    assert!(matches!(
        bad_bc,
        Err(EngineError::Validation {
            code: "BARCODE_MISMATCH",
            ..
        })
    ));

    let packed = block_on(OrderModuleService::scan_to_pack_verify_occ(
        &store,
        &sink,
        &owner,
        ScanToPackInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            order_item_id: oi_id.clone(),
            expected_barcode: "8901234567890".to_string(),
            scanned_barcode: "8901234567890".to_string(),
            pack_weight_grams: 450,
            packed_qty_delta: 1,
            pack_photo_b2_key: Some("orders/packs/ord_pack_1.jpg".to_string()),
            serial_imei: Some("IMEI-9988776655".to_string()),
        },
        20_200,
    ))
    .expect("scan to pack 1");
    assert_eq!(packed.items.first().expect("item").packed_quantity, 1);
    assert_eq!(packed.order.pack_weight_grams, Some(450));

    // Order Lock prevents further scan_to_pack until unlocked
    let locked = block_on(OrderModuleService::set_order_locked(
        &store,
        &sink,
        &owner,
        &packed.order.id,
        packed.order.version,
        true,
        20_250,
    ))
    .expect("lock order");
    assert!(locked.order.is_locked);
    assert!(block_on(OrderModuleService::scan_to_pack_verify_occ(
        &store,
        &sink,
        &owner,
        ScanToPackInput {
            order_id: locked.order.id.clone(),
            expected_version: locked.order.version,
            order_item_id: oi_id,
            expected_barcode: "8901234567890".to_string(),
            scanned_barcode: "8901234567890".to_string(),
            pack_weight_grams: 450,
            packed_qty_delta: 1,
            pack_photo_b2_key: None,
            serial_imei: None,
        },
        20_260,
    ))
    .is_err());

    let unlocked = block_on(OrderModuleService::set_order_locked(
        &store,
        &sink,
        &owner,
        &locked.order.id,
        locked.order.version,
        false,
        20_300,
    ))
    .expect("unlock order");

    // RaceSqlStore: bump orders.version behind complete_or_archive's back -> OCC aborts atomically!
    let race_store = RaceSqlStore::new(store);
    race_store.arm_once(SqlStmt::new(
        "UPDATE orders SET version = version + 10 WHERE shop_id = ? AND id = ?",
        vec![(&shop_id).into(), (&unlocked.order.id).into()],
    ));
    let race_err = block_on(OrderModuleService::complete_or_archive_order(
        &race_store,
        &sink,
        &owner,
        &unlocked.order.id,
        unlocked.order.version,
        None,
        20_400,
    ));
    assert!(matches!(race_err, Err(EngineError::Conflict { .. })));
}
