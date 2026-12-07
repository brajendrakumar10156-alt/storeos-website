//! Real SQLite & pure math tests for Mixed-Tender Splits, Reverse-Priority vs Proportional Refunds,
//! and `CodRefundMode::StoreWalletOnly` preserving GiftCard returns (`storeos-order`).
#![allow(clippy::expect_used)]

use crate::engine_totals::{compute_mixed_tender_refund_plan, MixedTenderRefundPlan};
use crate::inputs::{
    PlaceOrderFromCartInput, ProcessReturnRefundInput, QcItemOutcomeInput, ReceiveReturnQcInput,
    RequestReturnInput, ReturnItemQtyInput, SyncShipmentRtoInput, UpdateStoreOrderPolicyInput,
};
use crate::models::OrderPaymentMode;
use crate::models_ops::{CodRefundMode, ReturnRefundMethod, ReturnStatus};
use crate::service::OrderModuleService;
use crate::test_sqlite::{
    build_ready_customer_cart, owner_ctx, sample_cart_line, setup_full_db, storefront_ctx,
};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::HashMap;
use storeos_cart::inputs::ApplyCreditLineInput;
use storeos_cart::models::CreditLineKind;
use storeos_cart::CartModuleService;
use storeos_kernel::types::CustomerId;

#[test]
fn tdd_mixed_tender_split_totals_reverse_priority_proportional_and_cod_giftcard() {
    // 1. Pure reverse priority: Cash 500 -> GiftCard 400 -> Loyalty 100
    let rev = compute_mixed_tender_refund_plan(50_000, 40_000, 10_000, 70_000, true, false)
        .expect("reverse plan");
    assert_eq!(
        rev,
        MixedTenderRefundPlan {
            cash_refund_minor: 50_000,
            store_credit_refund_minor: 0,
            gift_card_refund_minor: 20_000,
            loyalty_points_refund_minor: 0,
        }
    );

    // 2. Proportional split across [500, 400, 100] for 700 -> [350, 280, 70]
    let prop = compute_mixed_tender_refund_plan(50_000, 40_000, 10_000, 70_000, false, false)
        .expect("proportional plan");
    assert_eq!(prop.cash_refund_minor, 35_000);
    assert_eq!(prop.gift_card_refund_minor, 28_000);
    assert_eq!(prop.loyalty_points_refund_minor, 7_000);

    // 3. COD + GiftCard under StoreWalletOnly: Cash -> StoreCredit, GiftCard -> GiftCard
    let cod_mix = compute_mixed_tender_refund_plan(60_000, 40_000, 0, 80_000, true, true)
        .expect("cod + gc plan");
    assert_eq!(cod_mix.cash_refund_minor, 0);
    assert_eq!(cod_mix.store_credit_refund_minor, 60_000);
    assert_eq!(cod_mix.gift_card_refund_minor, 20_000);

    // 4. Real SQLite E2E: COD + GiftCard order permits ReturnRefundMethod::GiftCard even under StoreWalletOnly
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let cust_ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));

    block_on(OrderModuleService::update_store_policy(
        &store,
        &sink,
        &owner,
        UpdateStoreOrderPolicyInput {
            cod_refund_mode: Some(CodRefundMode::StoreWalletOnly),
            require_qc_before_refund: Some(false),
            ..Default::default()
        },
        10_000,
    ))
    .expect("policy store wallet only");

    let cart = build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust,
        "400001",
        vec![sample_cart_line("Kurta", 2, 50_000, None)],
        0,
        10_010,
    );
    let cart = block_on(CartModuleService::apply_credit_line(
        &store,
        &sink,
        &owner,
        &cart.cart.id,
        ApplyCreditLineInput {
            expected_cart_version: cart.cart.version,
            kind: CreditLineKind::GiftCard,
            reference: Some("GC-MIX".to_string()),
            reference_id: Some("gc_mix_1".to_string()),
            code_or_label: "GC-MIX".to_string(),
            amount_minor: 40_000,
            metadata: Map::new(),
        },
        None,
        10_050,
    ))
    .expect("apply gc on cart");

    let mut option_seller_map = HashMap::new();
    if let Some(sm) = cart.shipping_methods.first()
        && let Some(opt) = &sm.shipping_option_id
    {
        option_seller_map.insert(opt.clone(), sm.seller_id.clone());
    }
    let grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id,
            expected_cart_version: cart.cart.version,
            expected_cart_context_hash: None,
            payment_mode: OrderPaymentMode::Cod,
            payment_covered_minor: Some(0),
            option_seller_map,
            ..Default::default()
        },
        None,
        10_100,
    ))
    .expect("place mixed cod + gc order");
    let ord = grp.orders.first().expect("ord");
    let oi_id = ord.items.first().expect("item").order_item_id.clone();
    assert_eq!(ord.summary.gift_card_paid_minor, 40_000);
    assert_eq!(ord.summary.refundable_credit_remaining_minor, 40_000);

    let delivered = block_on(OrderModuleService::sync_shipment_or_rto_status(
        &store,
        &sink,
        &owner,
        SyncShipmentRtoInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            event_kind: "DELIVERED".to_string(),
            delivered_at_ms: Some(10_200),
            open_box_otp_plain: None,
        },
        10_200,
    ))
    .expect("deliver order");

    let ret = block_on(OrderModuleService::request_return(
        &store,
        &sink,
        &cust_ctx,
        RequestReturnInput {
            order_id: delivered.order.id.clone(),
            location_id: None,
            refund_method: ReturnRefundMethod::GiftCard,
            return_shipping_minor: None,
            return_shipping_name: None,
            unboxing_video_b2_key: None,
            items: vec![ReturnItemQtyInput {
                order_item_id: oi_id.clone(),
                quantity: 1,
                reason_id: None,
                is_remorse_return: false,
                note: None,
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        10_300,
    ))
    .expect("cod + gc order permits GiftCard return under StoreWalletOnly");

    let approved = block_on(OrderModuleService::approve_return(
        &store,
        &sink,
        &owner,
        &ret.id,
        ret.version,
        10_325,
    ))
    .expect("approve return");

    let qc = block_on(OrderModuleService::receive_return_with_qc(
        &store,
        &sink,
        &owner,
        ReceiveReturnQcInput {
            return_id: approved.id,
            expected_version: approved.version,
            qc_passed: true,
            qc_notes: "Unopened box".to_string(),
            items: vec![QcItemOutcomeInput {
                order_item_id: oi_id,
                good_qty: 1,
                damaged_or_fraud_qty: 0,
                restock_location_id: None,
                inventory_item_id: None,
            }],
        },
        10_350,
    ))
    .expect("receive qc");

    let refunded = block_on(OrderModuleService::process_return_refund(
        &store,
        &sink,
        &owner,
        ProcessReturnRefundInput {
            return_id: qc.id,
            expected_version: qc.version,
            refund_method: Some(ReturnRefundMethod::GiftCard),
            requested_refund_minor: Some(30_000),
            reference_id: Some("gc_mix_1".to_string()),
            note: Some("Restore original gift card".to_string()),
        },
        10_400,
    ))
    .expect("refund to GiftCard");
    assert_eq!(refunded.status, ReturnStatus::Refunded);
    assert_eq!(refunded.refund_method, ReturnRefundMethod::GiftCard);

    let after = block_on(OrderModuleService::get_order(&store, &owner, &ord.order.id))
        .expect("reload order");
    assert_eq!(after.summary.gift_card_paid_minor, 40_000);
    assert_eq!(after.summary.refundable_credit_remaining_minor, 10_000);

    // 5. Cash refund must NOT shrink refundable_credit_remaining_minor; StoreCredit cap & Return OCC enforced
    let cust2 = CustomerId::new();
    let cust2_ctx = storefront_ctx(shop_id.clone(), Some(cust2.clone()));
    let cart2 = build_ready_customer_cart(
        &store,
        &sink,
        &shop_id,
        cust2,
        "400001",
        vec![sample_cart_line("Jacket", 2, 50_000, None)],
        0,
        20_000,
    );
    let cart2 = block_on(CartModuleService::apply_credit_line(
        &store,
        &sink,
        &owner,
        &cart2.cart.id,
        ApplyCreditLineInput {
            expected_cart_version: cart2.cart.version,
            kind: CreditLineKind::GiftCard,
            reference: Some("GC-2".to_string()),
            reference_id: Some("gc_2".to_string()),
            code_or_label: "GC-2".to_string(),
            amount_minor: 40_000,
            metadata: Map::new(),
        },
        None,
        20_010,
    ))
    .expect("apply gc2");
    let mut opt2 = HashMap::new();
    if let Some(sm) = cart2.shipping_methods.first()
        && let Some(opt) = &sm.shipping_option_id
    {
        opt2.insert(opt.clone(), sm.seller_id.clone());
    }
    let grp2 = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust2_ctx,
        PlaceOrderFromCartInput {
            cart_id: cart2.cart.id,
            expected_cart_version: cart2.cart.version,
            expected_cart_context_hash: None,
            payment_mode: OrderPaymentMode::Prepaid,
            payment_covered_minor: Some(69_000),
            option_seller_map: opt2,
            ..Default::default()
        },
        None,
        20_020,
    ))
    .expect("place prepaid mixed order");
    let ord2 = grp2.orders.first().expect("ord2");
    let oi2 = ord2.items.first().expect("oi2").order_item_id.clone();
    let ord2 = block_on(OrderModuleService::sync_shipment_or_rto_status(
        &store,
        &sink,
        &owner,
        SyncShipmentRtoInput {
            order_id: ord2.order.id.clone(),
            expected_version: ord2.order.version,
            event_kind: "DELIVERED".to_string(),
            delivered_at_ms: Some(20_030),
            open_box_otp_plain: None,
        },
        20_030,
    ))
    .expect("deliver ord2");

    let ret2 = block_on(OrderModuleService::request_return(
        &store,
        &sink,
        &cust2_ctx,
        RequestReturnInput {
            order_id: ord2.order.id.clone(),
            location_id: None,
            refund_method: ReturnRefundMethod::OriginalPayment,
            return_shipping_minor: None,
            return_shipping_name: None,
            unboxing_video_b2_key: None,
            items: vec![ReturnItemQtyInput {
                order_item_id: oi2.clone(),
                quantity: 1,
                reason_id: None,
                is_remorse_return: false,
                note: None,
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        20_040,
    ))
    .expect("ret2");
    let ret2 = block_on(OrderModuleService::approve_return(&store, &sink, &owner, &ret2.id, ret2.version, 20_050))
        .expect("app2");
    let ret2_qc = block_on(OrderModuleService::receive_return_with_qc(
        &store,
        &sink,
        &owner,
        ReceiveReturnQcInput {
            return_id: ret2.id,
            expected_version: ret2.version,
            qc_passed: true,
            qc_notes: "OK".to_string(),
            items: vec![QcItemOutcomeInput {
                order_item_id: oi2,
                good_qty: 1,
                damaged_or_fraud_qty: 0,
                restock_location_id: None,
                inventory_item_id: None,
            }],
        },
        20_060,
    ))
    .expect("qc2");

    // StoreCredit refund exceeding total accounting order value rejected
    let over_sc = block_on(OrderModuleService::process_return_refund(
        &store,
        &sink,
        &owner,
        ProcessReturnRefundInput {
            return_id: ret2_qc.id.clone(),
            expected_version: ret2_qc.version,
            refund_method: Some(ReturnRefundMethod::StoreCredit),
            requested_refund_minor: Some(200_000),
            reference_id: None,
            note: None,
        },
        20_070,
    ))
    .expect_err("unbounded StoreCredit refund must fail");
    assert!(matches!(
        over_sc,
        storeos_kernel::types::EngineError::Validation { code: "REFUND_EXCEEDS_ORDER_HEADROOM", .. }
    ));

    // Cash refund of 50_000 preserves full 40_000 GiftCard refundable_credit_remaining_minor;
    // OCC race on returns aborts atomically before double-refunding
    let race_store = crate::test_sqlite::RaceSqlStore::new(store);
    race_store.arm_once(storeos_kernel::db::SqlStmt::new(
        "UPDATE returns SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop_id).into(), (&ret2_qc.id).into()],
    ));
    let ret_race = block_on(OrderModuleService::process_return_refund(
        &race_store,
        &sink,
        &owner,
        ProcessReturnRefundInput {
            return_id: ret2_qc.id.clone(),
            expected_version: ret2_qc.version,
            refund_method: Some(ReturnRefundMethod::OriginalPayment),
            requested_refund_minor: Some(50_000),
            reference_id: Some("cash_ref_race".to_string()),
            note: None,
        },
        20_079,
    ))
    .expect_err("return refund OCC race must Conflict");
    assert!(matches!(ret_race, storeos_kernel::types::EngineError::Conflict { .. }));

    let _ = block_on(OrderModuleService::process_return_refund(
        &race_store,
        &sink,
        &owner,
        ProcessReturnRefundInput {
            return_id: ret2_qc.id.clone(),
            expected_version: ret2_qc.version + 1,
            refund_method: Some(ReturnRefundMethod::OriginalPayment),
            requested_refund_minor: Some(50_000),
            reference_id: Some("cash_ref_1".to_string()),
            note: None,
        },
        20_080,
    ))
    .expect("cash refund");
    let ord2_after_cash = block_on(OrderModuleService::get_order(&race_store, &owner, &ord2.order.id))
        .expect("ord2 after cash");
    assert_eq!(ord2_after_cash.summary.refundable_credit_remaining_minor, 40_000);
    assert_eq!(ord2_after_cash.summary.refunded_total_minor, 50_000);
}
