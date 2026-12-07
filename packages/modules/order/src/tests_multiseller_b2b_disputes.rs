//! Real SQLite TDD tests for Multi-Seller `OrderGroup` splits, B2B PO checks/approval,
//! Hyperswitch dispute headroom locking, zero-PII RTO hashes, and RTO analytics (`storeos-order`).
#![allow(clippy::expect_used)]

use crate::inputs::{
    CancelOrderInput, PlaceOrderFromCartInput, RecordOrderTransactionInput, SyncShipmentRtoInput,
    UpdateStoreOrderPolicyInput,
};
use crate::models::{OrderPaymentMode, OrderPaymentStatus, OrderStatus};
use crate::service::OrderModuleService;
use crate::test_sqlite::{
    build_ready_customer_cart, owner_ctx, place_prepaid_order_fixture, sample_cart_line,
    setup_full_db, storefront_ctx,
};
use futures::executor::block_on;
use storeos_cart::inputs::UpdateCartInput;
use storeos_cart::CartModuleService;
use storeos_kernel::types::{CompanyId, CustomerId, EngineError, SellerId};

#[test]
fn tdd_multi_seller_group_split_and_zero_paise_drift() {
    let (store, sink, shop_id) = setup_full_db();
    let cust = CustomerId::new();
    let ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));

    let (seller_a, seller_b, seller_c) = (SellerId::new(), SellerId::new(), SellerId::new());
    let cart = build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust,
        "400001",
        vec![
            sample_cart_line("Seller A Watch", 1, 100_000, Some(seller_a.clone())),
            sample_cart_line("Seller B Shoes", 1, 200_000, Some(seller_b.clone())),
            sample_cart_line("Seller C Bag", 1, 50_000, Some(seller_c.clone())),
        ],
        9_000,
        10_000,
    );

    let grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &ctx,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(),
            expected_cart_version: cart.cart.version,
            payment_mode: OrderPaymentMode::Prepaid,
            payment_covered_minor: Some(cart.totals.total_minor),
            ..Default::default()
        },
        None,
        10_100,
    ))
    .expect("place 3-seller group");

    assert_eq!(grp.orders.len(), 3);
    assert_eq!(grp.total_minor, cart.totals.total_minor);
    let sellers: Vec<_> = grp.orders.iter().filter_map(|o| o.order.seller_id.clone()).collect();
    assert!(sellers.contains(&seller_a) && sellers.contains(&seller_b) && sellers.contains(&seller_c));

    // Canceling Seller A child order does NOT affect Seller B or Seller C
    let ord_a = grp.orders.first().expect("child a");
    let canceled_a = block_on(OrderModuleService::cancel_order(
        &store,
        &sink,
        &ctx,
        CancelOrderInput {
            order_id: ord_a.order.id.clone(),
            expected_version: ord_a.order.version,
            reason: Some("Customer changed mind on item A".to_string()),
            refund_payments: true,
            guest_lookup_token: None,
            verification_email: None,
            verification_phone: None,
        },
        10_200,
    ))
    .expect("cancel child A");
    assert_eq!(canceled_a.order.status, OrderStatus::Canceled);

    let ord_b_id = &grp.orders.get(1).expect("child b").order.id;
    let ord_b = block_on(OrderModuleService::get_order(&store, &ctx, ord_b_id)).expect("b active");
    assert_eq!(ord_b.order.status, OrderStatus::Pending);
}

#[test]
fn tdd_b2b_po_duplicate_and_approval_threshold_policy() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));
    let comp = CompanyId::new();

    let c1 = build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust.clone(),
        "400001",
        vec![sample_cart_line("Industrial Printer", 2, 150_000, None)],
        0,
        30_000,
    );
    let c1 = block_on(CartModuleService::update_cart(
        &store,
        &sink,
        &ctx,
        &c1.cart.id,
        UpdateCartInput {
            expected_version: c1.cart.version,
            company_id: Some(Some(comp.clone())),
            po_number: Some(Some("PO-ENT-2026-001".to_string())),
            ..Default::default()
        },
        &Default::default(),
        None,
        30_050,
    ))
    .expect("set B2B PO");

    // po_date > ship_until_ms rejected cleanly
    let bad_dates = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &ctx,
        PlaceOrderFromCartInput {
            cart_id: c1.cart.id.clone(),
            expected_cart_version: c1.cart.version,
            payment_covered_minor: Some(c1.totals.total_minor),
            is_b2b_order: true,
            po_date_ms: Some(50_000),
            ship_until_ms: Some(40_000),
            ..Default::default()
        },
        None,
        30_100,
    ));
    assert!(matches!(bad_dates, Err(EngineError::Validation { code: "INVALID_SHIP_UNTIL_DATE", .. })));

    // Place order exceeding approval threshold -> enters RequiresAction
    let grp1 = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &ctx,
        PlaceOrderFromCartInput {
            cart_id: c1.cart.id.clone(),
            expected_cart_version: c1.cart.version,
            payment_covered_minor: Some(c1.totals.total_minor),
            is_b2b_order: true,
            requires_b2b_approval_above_minor: Some(100_000),
            po_date_ms: Some(25_000),
            ship_until_ms: Some(90_000),
            ..Default::default()
        },
        None,
        30_200,
    ))
    .expect("place B2B awaiting approval");
    let b2b_ord = grp1.orders.first().expect("b2b order");
    assert_eq!(b2b_ord.order.status, OrderStatus::RequiresAction);

    let confirmed = block_on(OrderModuleService::approve_or_hold_b2b_order(
        &store,
        &sink,
        &owner,
        &b2b_ord.order.id,
        b2b_ord.order.version,
        true,
        Some("CFO signed PO".to_string()),
        30_250,
    ))
    .expect("approve B2B");
    assert_eq!(confirmed.order.status, OrderStatus::Confirmed);

    // Second order with duplicate PO blocked when allow_multiple_po = false
    let c2 = build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust,
        "400001",
        vec![sample_cart_line("Spare Toner", 1, 20_000, None)],
        0,
        30_300,
    );
    let c2 = block_on(CartModuleService::update_cart(
        &store,
        &sink,
        &ctx,
        &c2.cart.id,
        UpdateCartInput {
            expected_version: c2.cart.version,
            company_id: Some(Some(comp)),
            po_number: Some(Some("PO-ENT-2026-001".to_string())),
            ..Default::default()
        },
        &Default::default(),
        None,
        30_350,
    ))
    .expect("set dup PO on cart2");

    let dup_err = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &ctx,
        PlaceOrderFromCartInput {
            cart_id: c2.cart.id.clone(),
            expected_cart_version: c2.cart.version,
            payment_covered_minor: Some(c2.totals.total_minor),
            ..Default::default()
        },
        None,
        30_400,
    ));
    assert!(matches!(dup_err, Err(EngineError::Conflict { .. })));

    // Enable allow_multiple_po via Admin Policy -> now duplicate PO succeeds cleanly
    block_on(OrderModuleService::update_store_policy(
        &store,
        &sink,
        &owner,
        UpdateStoreOrderPolicyInput { allow_multiple_po: Some(true), ..Default::default() },
        30_450,
    ))
    .expect("enable multi po");
    let grp2 = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &ctx,
        PlaceOrderFromCartInput {
            cart_id: c2.cart.id,
            expected_cart_version: c2.cart.version,
            payment_covered_minor: Some(c2.totals.total_minor),
            ..Default::default()
        },
        None,
        30_500,
    ))
    .expect("dup po allowed now");
    assert_eq!(grp2.orders.len(), 1);
}

#[test]
fn tdd_chargeback_dispute_headroom_and_rto_hash_firewall() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let grp = place_prepaid_order_fixture(&store, &sink, &shop_id, cust.clone(), 100_000, 1, 40_000);
    let ord = grp.orders.first().expect("order");
    let paid = ord.summary.paid_total_minor;
    assert!(paid > 50_000);

    // Record active dispute hold of 40_000 minor -> headroom drops by 40_000
    let hold_amt = 40_000;
    let disputed = block_on(OrderModuleService::record_order_transaction(
        &store,
        &sink,
        &owner,
        RecordOrderTransactionInput {
            order_id: ord.order.id.clone(),
            amount_minor: hold_amt,
            reference: Some("RAZORPAY_DISPUTE".to_string()),
            reference_id: Some("disp_001".to_string()),
            return_id: None,
            claim_id: None,
            payment_collection_id: None,
            is_dispute_hold: true,
            note: Some("Customer filed chargeback".to_string()),
        },
        40_100,
    ))
    .expect("record dispute hold");
    assert_eq!(disputed.order.payment_status, OrderPaymentStatus::ChargebackDisputed);
    assert_eq!(disputed.summary.refundable_remaining_minor, paid - hold_amt);

    // Attempting to refund more than headroom fails!
    let over_ref = block_on(OrderModuleService::record_order_transaction(
        &store,
        &sink,
        &owner,
        RecordOrderTransactionInput {
            order_id: ord.order.id.clone(),
            amount_minor: -(paid - hold_amt + 1_000),
            reference: Some("REFUND".to_string()),
            reference_id: None,
            return_id: None,
            claim_id: None,
            payment_collection_id: None,
            is_dispute_hold: false,
            note: None,
        },
        40_200,
    ));
    assert!(matches!(over_ref, Err(EngineError::Conflict { .. })));

    // Resolve dispute hold as LOST -> disputed funds convert to negative chargeback loss
    let dispute_tx = disputed.transactions.iter().find(|t| t.is_dispute_hold).expect("tx").id.clone();
    let lost = block_on(OrderModuleService::resolve_dispute_hold(
        &store, &sink, &owner, &ord.order.id, &dispute_tx, false, 40_300,
    ))
    .expect("resolve dispute lost");
    assert_eq!(lost.summary.disputed_total_minor, 0);
    assert_eq!(lost.summary.refunded_total_minor, hold_amt);
    assert_eq!(lost.summary.refundable_remaining_minor, paid - hold_amt);

    // Zero-PII RTO hash test: COD order marked RTO_DELIVERED increments customer_rto_hashes
    let cod_cart = build_ready_customer_cart(
        &store, &sink, &shop_id, cust.clone(), "201301",
        vec![sample_cart_line("COD Headphones", 1, 50_000, None)],
        0, 41_000,
    );
    let cust_ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));
    let cod_grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        PlaceOrderFromCartInput {
            cart_id: cod_cart.cart.id.clone(),
            expected_cart_version: cod_cart.cart.version,
            payment_mode: OrderPaymentMode::Cod,
            ..Default::default()
        },
        None,
        41_050,
    ))
    .expect("place first COD order");
    let mut cur = cod_grp.orders.first().expect("cod").clone();
    for (ev, ts) in [("SHIPPED", 41_100), ("RTO_INITIATED", 41_150), ("RTO_DELIVERED", 41_200)] {
        cur = block_on(OrderModuleService::sync_shipment_or_rto_status(
            &store,
            &sink,
            &owner,
            SyncShipmentRtoInput {
                order_id: cur.order.id.clone(),
                expected_version: cur.order.version,
                event_kind: ev.to_string(),
                delivered_at_ms: None,
                open_box_otp_plain: None,
            },
            ts,
        ))
        .expect(ev);
    }

    let rto_cnt = block_on(OrderModuleService::lookup_rto_hash_count(&store, &owner, "+919820011223"))
        .expect("rto hash lookup");
    assert_eq!(rto_cnt, 1);

    // Second high-value COD order on high-risk pincode + prior RTO hash triggers COD block!
    let risky_cart = build_ready_customer_cart(
        &store, &sink, &shop_id, cust, "201301",
        vec![sample_cart_line("Expensive Watch", 1, 600_000, None)],
        0, 42_000,
    );
    let blocked_cod = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        PlaceOrderFromCartInput {
            cart_id: risky_cart.cart.id.clone(),
            expected_cart_version: risky_cart.cart.version,
            payment_mode: OrderPaymentMode::Cod,
            ..Default::default()
        },
        None,
        42_050,
    ));
    assert!(matches!(blocked_cod, Err(EngineError::Validation { code: "COD_BLOCKED_BY_RTO_SHIELD", .. })));

    let analytics = block_on(OrderModuleService::analytics_rto_summary(
        &store, &owner, None, None, 42_100,
    ))
    .expect("rto summary");
    assert_eq!(analytics.total_orders, 2);
    assert_eq!(analytics.rto_orders, 1);
}
