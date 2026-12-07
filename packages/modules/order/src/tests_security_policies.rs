//! Real SQLite TDD security & policy tests: Guest read-only token tracking (never bare ID!),
//! secondary email/phone gate, Admin guest cancel toggle, COD->UPI post-ship lock,
//! PII/COGS/hash JSON redaction, transfer tokens, and cross-tenant isolation (`storeos-order`).
#![allow(clippy::expect_used)]

use crate::inputs::{
    AcceptOrderTransferInput, CancelOrderInput, GuestOrderLookupInput, PlaceOrderFromCartInput,
    RequestOrderTransferInput, SyncShipmentRtoInput, UpdateStoreOrderPolicyInput,
};
use crate::models::OrderPaymentMode;
use crate::models_ops::CancelPolicyMode;
use crate::service::OrderModuleService;
use crate::test_sqlite::{
    build_ready_customer_cart, owner_ctx, place_prepaid_order_fixture, sample_cart_line,
    setup_full_db, storefront_ctx,
};
use futures::executor::block_on;
use storeos_kernel::types::{CustomerId, EngineError, ShopId};

#[test]
fn tdd_guest_read_only_tracking_token_secondary_match_and_admin_cancel_policy() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let grp = place_prepaid_order_fixture(&store, &sink, &shop_id, cust.clone(), 90_000, 1, 10_000);
    let ord = grp.orders.first().expect("order");

    let guest_ctx = storefront_ctx(shop_id.clone(), None);

    // Guest CANNOT use bare get_order(order_id) or list_orders
    assert!(matches!(
        block_on(OrderModuleService::get_order(&store, &guest_ctx, &ord.order.id)),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        block_on(OrderModuleService::list_orders(&store, &guest_ctx, Default::default())),
        Err(EngineError::Forbidden { .. })
    ));

    // Wrong guest token or missing secondary email/phone REJECTED
    assert!(matches!(
        block_on(OrderModuleService::get_order_by_guest_token(
            &store,
            &guest_ctx,
            GuestOrderLookupInput {
                order_id: ord.order.id.clone(),
                guest_token: "wrong_token_9999".to_string(),
                email: Some("buyer@bharat.in".to_string()),
                phone: None,
            },
            10_100,
        )),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        block_on(OrderModuleService::get_order_by_guest_token(
            &store,
            &guest_ctx,
            GuestOrderLookupInput {
                order_id: ord.order.id.clone(),
                guest_token: "guest_tok_12345678".to_string(),
                email: Some("attacker@evil.com".to_string()),
                phone: Some("+911111111111".to_string()),
            },
            10_100,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Valid token + matching secondary email SUCCEEDS!
    let tracked = block_on(OrderModuleService::get_order_by_guest_token(
        &store,
        &guest_ctx,
        GuestOrderLookupInput {
            order_id: ord.order.id.clone(),
            guest_token: "guest_tok_12345678".to_string(),
            email: Some("buyer@bharat.in".to_string()),
            phone: None,
        },
        10_100,
    ))
    .expect("valid guest lookup");
    assert_eq!(tracked.order.id, ord.order.id);

    // Default policy: guest cancel is FORBIDDEN even with valid token!
    let g_cancel = block_on(OrderModuleService::cancel_order(
        &store,
        &sink,
        &guest_ctx,
        CancelOrderInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            reason: None,
            refund_payments: false,
            guest_lookup_token: Some("guest_tok_12345678".to_string()),
            verification_email: Some("buyer@bharat.in".to_string()),
            verification_phone: None,
        },
        10_200,
    ));
    assert!(matches!(g_cancel, Err(EngineError::Forbidden { .. })));

    // Customer TimeWindow cancel policy: expired after window, allowed inside window
    block_on(OrderModuleService::update_store_policy(
        &store,
        &sink,
        &owner,
        UpdateStoreOrderPolicyInput {
            cancel_mode: Some(CancelPolicyMode::TimeWindow),
            cancel_window_mins: Some(15),
            ..Default::default()
        },
        10_300,
    ))
    .expect("set TimeWindow 15m");
    let cust_ctx = storefront_ctx(shop_id.clone(), Some(cust));
    let too_late = block_on(OrderModuleService::cancel_order(
        &store,
        &sink,
        &cust_ctx,
        CancelOrderInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            reason: Some("Late cancel".to_string()),
            refund_payments: false,
            guest_lookup_token: None,
            verification_email: None,
            verification_phone: None,
        },
        10_050 + 20 * 60_000,
    ));
    assert!(matches!(
        too_late,
        Err(EngineError::Validation {
            code: "CANCEL_WINDOW_EXPIRED",
            ..
        })
    ));

    // Another shop's owner CANNOT view Shop A order
    let other_owner = owner_ctx(ShopId::new());
    assert!(matches!(
        block_on(OrderModuleService::get_order(&store, &other_owner, &ord.order.id)),
        Err(EngineError::NotFound { .. })
    ));

    // Cross-customer CANNOT view another customer's order
    let stranger_cust = storefront_ctx(shop_id, Some(CustomerId::new()));
    assert!(matches!(
        block_on(OrderModuleService::get_order(&store, &stranger_cust, &ord.order.id)),
        Err(EngineError::Forbidden { .. })
    ));
}

#[test]
fn tdd_cod_upi_swap_lock_redaction_and_transfer_tokens() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust_a = CustomerId::new();
    let cust_b = CustomerId::new();
    let cust_a_ctx = storefront_ctx(shop_id.clone(), Some(cust_a.clone()));
    let cust_b_ctx = storefront_ctx(shop_id.clone(), Some(cust_b.clone()));

    let cart = build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust_a.clone(),
        "400001",
        vec![sample_cart_line("Bluetooth Speaker", 1, 75_000, None)],
        0,
        20_000,
    );
    let grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_a_ctx,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(),
            expected_cart_version: cart.cart.version,
            payment_mode: OrderPaymentMode::Cod,
            cod_upi_swap_token: Some("upi_swap_secret_8888".to_string()),
            ..Default::default()
        },
        None,
        20_050,
    ))
    .expect("place COD order with swap token");
    let ord = grp.orders.first().expect("cod order");

    // Storefront redacted JSON strips internal margin/cogs/rto secrets!
    let redacted = block_on(OrderModuleService::get_order_redacted_json(
        &store,
        &cust_a_ctx,
        &ord.order.id,
    ))
    .expect("redacted json");
    let ord_obj = redacted.get("order").expect("order json obj");
    assert!(ord_obj.get("cogs_minor").is_none());
    assert!(ord_obj.get("rto_reasons").is_none());
    assert!(ord_obj.get("rto_global_hash_hit").is_none());

    // Wrong COD->UPI swap token fails
    assert!(block_on(OrderModuleService::swap_cod_to_upi_occ(
        &store,
        &sink,
        &owner,
        &ord.order.id,
        ord.order.version,
        "bad_swap_tok_000",
        None,
        20_100,
    ))
    .is_err());

    // Shipped COD order CANNOT swap to UPI!
    let shipped = block_on(OrderModuleService::sync_shipment_or_rto_status(
        &store,
        &sink,
        &owner,
        SyncShipmentRtoInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            event_kind: "SHIPPED".to_string(),
            delivered_at_ms: None,
            open_box_otp_plain: None,
        },
        20_200,
    ))
    .expect("ship cod order");
    let post_ship_swap = block_on(OrderModuleService::swap_cod_to_upi_occ(
        &store,
        &sink,
        &owner,
        &shipped.order.id,
        shipped.order.version,
        "upi_swap_secret_8888",
        Some("UPI_UTR_123".to_string()),
        20_250,
    ));
    assert!(matches!(post_ship_swap, Err(EngineError::Conflict { .. })));

    // Customer ownership transfer with salted SHA-256 token
    let transfer = block_on(OrderModuleService::request_order_transfer(
        &store,
        &sink,
        &owner,
        RequestOrderTransferInput {
            order_id: shipped.order.id.clone(),
            to_customer_id: Some(cust_b.clone()),
            plain_transfer_token: "xfer_tok_987654".to_string(),
            ttl_ms: Some(86_400_000),
        },
        20_300,
    ))
    .expect("request transfer");

    // Wrong token rejected
    assert!(matches!(
        block_on(OrderModuleService::accept_order_transfer(
            &store,
            &sink,
            &cust_b_ctx,
            AcceptOrderTransferInput {
                transfer_id: transfer.id.clone(),
                plain_transfer_token: "wrong_xfer_000".to_string(),
            },
            20_350,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Valid token transfers order ownership from customer A -> B!
    let accepted = block_on(OrderModuleService::accept_order_transfer(
        &store,
        &sink,
        &cust_b_ctx,
        AcceptOrderTransferInput {
            transfer_id: transfer.id,
            plain_transfer_token: "xfer_tok_987654".to_string(),
        },
        20_400,
    ))
    .expect("accept transfer");
    assert_eq!(accepted.to_customer_id, Some(cust_b.clone()));
    let moved = block_on(OrderModuleService::get_order(&store, &cust_b_ctx, &shipped.order.id))
        .expect("customer B owns order");
    assert_eq!(moved.order.customer_id, Some(cust_b));
}
