//! Real SQLite TDD tests for Versioned `OrderChange` previews, Hybrid vs StrictSingle locks,
//! atomic v+1 ledger snapshots, historical version replay, and non-destructive revert (`storeos-order`).
#![allow(clippy::expect_used)]

use crate::inputs::{
    AddOrderChangeActionInput, BeginOrderChangeInput, CancelOrderInput, RequestReturnInput,
    ReturnItemQtyInput, SyncShipmentRtoInput, UpdateStoreOrderPolicyInput,
};
use crate::models_ops::{OrderChangeActionKind, OrderChangeLockMode, OrderChangeStatus, OrderChangeType, ReturnRefundMethod};
use crate::repository::OrderRepository;
use crate::service::OrderModuleService;
use crate::test_sqlite::{owner_ctx, place_prepaid_order_fixture, setup_full_db, storefront_ctx};
use futures::executor::block_on;
use serde_json::{json, Map};
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{CustomerId, EngineError};

#[test]
fn tdd_order_change_preview_confirm_history_and_revert() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();

    // Paid = 105_000 (item 100_000 + ship 5_000 + 9% tax 9_000 = 114_000 -> wait calculate exact)
    let grp = place_prepaid_order_fixture(&store, &sink, &shop_id, cust, 100_000, 1, 10_000);
    let ord = grp.orders.first().expect("order");
    let orig_total = ord.summary.current_order_total_minor;
    let item_ref = ord.items.first().expect("item").order_item_id.to_string();

    let ch = block_on(OrderModuleService::begin_order_change(
        &store,
        &sink,
        &owner,
        BeginOrderChangeInput {
            order_id: ord.order.id.clone(),
            change_type: OrderChangeType::Edit,
            description: Some("Bump qty and add express surcharge".to_string()),
            internal_note: None,
            carry_over_promotions: true,
            no_notification: false,
            metadata: Map::new(),
        },
        11_000,
    ))
    .expect("begin edit");

    // Hybrid policy blocks a second simultaneous structural Edit while first is Pending
    let second_edit = block_on(OrderModuleService::begin_order_change(
        &store,
        &sink,
        &owner,
        BeginOrderChangeInput {
            order_id: ord.order.id.clone(),
            change_type: OrderChangeType::Edit,
            description: None,
            internal_note: None,
            carry_over_promotions: true,
            no_notification: false,
            metadata: Map::new(),
        },
        11_050,
    ));
    assert!(matches!(second_edit, Err(EngineError::Conflict { .. })));

    let mut d1 = Map::new();
    d1.insert("quantity".to_string(), json!(2));
    let ch = block_on(OrderModuleService::add_change_action(
        &store,
        &sink,
        &owner,
        AddOrderChangeActionInput {
            order_change_id: ch.id.clone(),
            action: OrderChangeActionKind::ItemUpdate,
            reference: None,
            reference_id: Some(item_ref),
            amount_minor: None,
            internal_note: None,
            details: d1,
        },
        11_100,
    ))
    .expect("add item update");
    assert_eq!(ch.status, OrderChangeStatus::Requested);

    let mut d2 = Map::new();
    d2.insert("name".to_string(), json!("Express Upgrade"));
    let ch = block_on(OrderModuleService::add_change_action(
        &store,
        &sink,
        &owner,
        AddOrderChangeActionInput {
            order_change_id: ch.id.clone(),
            action: OrderChangeActionKind::ShippingAdd,
            reference: None,
            reference_id: None,
            amount_minor: Some(15_000),
            internal_note: None,
            details: d2,
        },
        11_150,
    ))
    .expect("add shipping");

    // Non-mutating preview computes delta without bumping DB version
    let preview = block_on(OrderModuleService::preview_order_change(&store, &owner, &ch.id))
        .expect("preview change");
    assert!(preview.summary_diff.current_order_total_minor > 0);
    let db_still_v1 = block_on(OrderModuleService::get_order(&store, &owner, &ord.order.id))
        .expect("get order");
    assert_eq!(db_still_v1.order.version, 1);
    assert_eq!(db_still_v1.summary.current_order_total_minor, orig_total);

    // Confirm change -> bumps to v2, retains v1 history snapshot
    let v2 = block_on(OrderModuleService::confirm_order_change(
        &store,
        &sink,
        &owner,
        &ch.id,
        1,
        11_200,
    ))
    .expect("confirm change");
    assert_eq!(v2.order.version, 2);
    assert_eq!(v2.items.first().expect("v2 item").quantity, 2);
    assert!(v2.summary.current_order_total_minor > orig_total);
    assert!(sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::OrderChangeConfirmed { new_version: 2, .. }
    )));

    let v1_replay = block_on(OrderRepository::hydrate_order_at_version(
        &store,
        &shop_id,
        &ord.order.id,
        Some(1),
    ))
    .expect("v1 replay ok")
    .expect("v1 exists");
    assert_eq!(v1_replay.items.first().expect("v1 item").quantity, 1);
    assert_eq!(v1_replay.summary.current_order_total_minor, orig_total);

    // Non-destructive revert clones v1 forward into v3 while keeping v2 history
    let v3 = block_on(OrderModuleService::revert_last_version(
        &store,
        &sink,
        &owner,
        &ord.order.id,
        2,
        11_300,
    ))
    .expect("revert last version");
    assert_eq!(v3.order.version, 3);
    assert_eq!(v3.items.first().expect("v3 item").quantity, 1);
    assert_eq!(v3.summary.current_order_total_minor, orig_total);

    // Cancel pending change test
    let ch2 = block_on(OrderModuleService::begin_order_change(
        &store,
        &sink,
        &owner,
        BeginOrderChangeInput {
            order_id: ord.order.id.clone(),
            change_type: OrderChangeType::Edit,
            description: None,
            internal_note: None,
            carry_over_promotions: true,
            no_notification: false,
            metadata: Map::new(),
        },
        11_400,
    ))
    .expect("begin ch2");
    let declined = block_on(OrderModuleService::decline_or_cancel_change(
        &store,
        &sink,
        &owner,
        &ch2.id,
        OrderChangeStatus::Declined,
        Some("Merchant declined edit".to_string()),
        11_450,
    ))
    .expect("decline ch2");
    assert_eq!(declined.status, OrderChangeStatus::Declined);
}

#[test]
fn tdd_admin_change_lock_mode_hybrid_vs_strict_single() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let mut cust_ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));
    let cart = crate::test_sqlite::build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust,
        "400001",
        vec![
            crate::test_sqlite::sample_cart_line("Shirt", 2, 50_000, None),
            crate::test_sqlite::sample_cart_line("Trouser", 2, 80_000, None),
        ],
        0,
        20_000,
    );
    let grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        crate::inputs::PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(),
            expected_cart_version: cart.cart.version,
            payment_covered_minor: Some(cart.totals.total_minor),
            ..Default::default()
        },
        None,
        20_100,
    ))
    .expect("place multi-item order");
    let ord = grp.orders.first().expect("order");
    let ord = block_on(OrderModuleService::sync_shipment_or_rto_status(
        &store,
        &sink,
        &owner,
        SyncShipmentRtoInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            event_kind: "DELIVERED".to_string(),
            delivered_at_ms: Some(20_500),
            open_box_otp_plain: None,
        },
        20_500,
    ))
    .expect("mark delivered");

    // Default Hybrid policy allows parallel RMA Return requests across items
    cust_ctx = storefront_ctx(shop_id.clone(), ord.order.customer_id.clone());
    let item1 = ord.items.first().expect("item 1").order_item_id.clone();
    let item2 = ord.items.get(1).expect("item 2").order_item_id.clone();
    let r1 = block_on(OrderModuleService::request_return(
        &store,
        &sink,
        &cust_ctx,
        RequestReturnInput {
            order_id: ord.order.id.clone(),
            location_id: None,
            refund_method: ReturnRefundMethod::OriginalPayment,
            return_shipping_minor: None,
            return_shipping_name: None,
            unboxing_video_b2_key: None,
            items: vec![ReturnItemQtyInput {
                order_item_id: item1,
                quantity: 1,
                reason_id: None,
                is_remorse_return: false,
                note: None,
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        21_000,
    ))
    .expect("return 1");
    let r2 = block_on(OrderModuleService::request_return(
        &store,
        &sink,
        &cust_ctx,
        RequestReturnInput {
            order_id: ord.order.id.clone(),
            location_id: None,
            refund_method: ReturnRefundMethod::OriginalPayment,
            return_shipping_minor: None,
            return_shipping_name: None,
            unboxing_video_b2_key: None,
            items: vec![ReturnItemQtyInput {
                order_item_id: item2,
                quantity: 1,
                reason_id: None,
                is_remorse_return: false,
                note: None,
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        21_050,
    ))
    .expect("hybrid allows parallel return 2");
    assert_ne!(r1.id, r2.id);

    // Admin switches to StrictSingle -> any concurrent OrderChange fails
    block_on(OrderModuleService::update_store_policy(
        &store,
        &sink,
        &owner,
        UpdateStoreOrderPolicyInput {
            order_change_lock_mode: Some(OrderChangeLockMode::StrictSingle),
            ..Default::default()
        },
        21_100,
    ))
    .expect("enable StrictSingle");

    let _ch_a = block_on(OrderModuleService::begin_order_change(
        &store,
        &sink,
        &owner,
        BeginOrderChangeInput {
            order_id: ord.order.id.clone(),
            change_type: OrderChangeType::ReturnRequest,
            description: None,
            internal_note: None,
            carry_over_promotions: true,
            no_notification: false,
            metadata: Map::new(),
        },
        21_150,
    ))
    .expect("first change in StrictSingle");

    let ch_b = block_on(OrderModuleService::begin_order_change(
        &store,
        &sink,
        &owner,
        BeginOrderChangeInput {
            order_id: ord.order.id.clone(),
            change_type: OrderChangeType::Claim,
            description: None,
            internal_note: None,
            carry_over_promotions: true,
            no_notification: false,
            metadata: Map::new(),
        },
        21_200,
    ));
    assert!(matches!(ch_b, Err(EngineError::Conflict { .. })));

    // Fulfilled/delivered order cannot be canceled
    let cancel_after_delivery = block_on(OrderModuleService::cancel_order(
        &store,
        &sink,
        &owner,
        CancelOrderInput {
            order_id: ord.order.id,
            expected_version: ord.order.version,
            reason: None,
            refund_payments: false,
            guest_lookup_token: None,
            verification_email: None,
            verification_phone: None,
        },
        21_300,
    ));
    assert!(matches!(cancel_after_delivery, Err(EngineError::Conflict { .. })));
}
