//! Real SQLite TDD tests for Returns, Brick-in-Box QC + Inventory restock hook,
//! Remorse restocking fee, Claim `Replace` vs `Refund`, Exchanges w/ bonus, and Reorder link (`storeos-order`).
#![allow(clippy::expect_used)]

use crate::inputs::{
    ClaimItemInput, CreateOrderClaimInput, CreateOrderExchangeInput, ExchangeOutboundItemInput,
    ProcessReturnRefundInput, QcItemOutcomeInput, ReceiveReturnQcInput, RequestReturnInput,
    ReturnItemQtyInput, SyncShipmentRtoInput, UpdateStoreOrderPolicyInput,
};
use crate::models_ops::{
    OrderClaimReason, OrderClaimStatus, OrderClaimType, ReturnRefundMethod, ReturnStatus,
};
use crate::service::OrderModuleService;
use crate::test_sqlite::{owner_ctx, place_prepaid_order_fixture, setup_full_db, storefront_ctx};
use futures::executor::block_on;
use serde_json::Map;
use storeos_inventory::inputs::{CreateInventoryItemInput, CreateInventoryLevelInput};
use storeos_inventory::{InventoryService, StockMovementFilter};
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{CustomerId, EngineError, LocationId};

#[test]
fn tdd_brick_in_box_qc_inventory_restock_remorse_fee_and_rbac() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let cust_ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));

    let grp = place_prepaid_order_fixture(&store, &sink, &shop_id, cust, 100_000, 2, 10_000);
    let ord = grp.orders.first().expect("ord");
    let oi_id = ord.items.first().expect("item").order_item_id.clone();

    // Admin sets 10_000 remorse restocking fee, unboxing video required, max 1 return / 30d
    block_on(OrderModuleService::update_store_policy(
        &store,
        &sink,
        &owner,
        UpdateStoreOrderPolicyInput {
            remorse_restocking_fee_minor: Some(10_000),
            require_unboxing_video: Some(true),
            max_returns_per_customer_30d: Some(1),
            ..Default::default()
        },
        10_050,
    ))
    .expect("update policy");

    // Pre-delivery return blocked
    let pre_deliv = block_on(OrderModuleService::request_return(
        &store,
        &sink,
        &cust_ctx,
        RequestReturnInput {
            order_id: ord.order.id.clone(),
            location_id: None,
            refund_method: ReturnRefundMethod::OriginalPayment,
            return_shipping_minor: None,
            return_shipping_name: None,
            unboxing_video_b2_key: Some("returns/videos/vid1.mp4".to_string()),
            items: vec![ReturnItemQtyInput {
                order_item_id: oi_id.clone(),
                quantity: 1,
                reason_id: None,
                is_remorse_return: true,
                note: None,
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        10_100,
    ));
    assert!(matches!(pre_deliv, Err(EngineError::Conflict { .. })));

    // Mark DELIVERED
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

    // Missing unboxing video rejected when require_unboxing_video = true
    let no_vid = block_on(OrderModuleService::request_return(
        &store,
        &sink,
        &cust_ctx,
        RequestReturnInput {
            order_id: delivered.order.id.clone(),
            location_id: None,
            refund_method: ReturnRefundMethod::OriginalPayment,
            return_shipping_minor: None,
            return_shipping_name: None,
            unboxing_video_b2_key: None,
            items: vec![ReturnItemQtyInput {
                order_item_id: oi_id.clone(),
                quantity: 2,
                reason_id: None,
                is_remorse_return: true,
                note: None,
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        10_300,
    ));
    assert!(matches!(
        no_vid,
        Err(EngineError::Validation {
            code: "UNBOXING_VIDEO_REQUIRED",
            ..
        })
    ));

    // Seed Inventory item + location to verify Brick-in-Box partial restock (+1 good, +1 fraud write-off)
    let inv_item = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &owner,
        vec![CreateInventoryItemInput {
            sku: "SKU-RET-01".to_string(),
            ..Default::default()
        }],
        10_320,
    ))
    .expect("inv item")
    .pop()
    .expect("one");
    let loc_id = LocationId::new();
    let _lvl = block_on(InventoryService::create_inventory_levels(
        &store,
        &sink,
        &owner,
        vec![CreateInventoryLevelInput {
            inventory_item_id: inv_item.id.clone(),
            location_id: loc_id.clone(),
            stocked_quantity: 5,
            incoming_quantity: 0,
            unavailable_quantity: 0,
            allow_backorder_default: false,
            metadata: None,
        }],
        10_330,
    ))
    .expect("inv level");

    // Customer submits remorse return for qty 2
    let ret = block_on(OrderModuleService::request_return(
        &store,
        &sink,
        &cust_ctx,
        RequestReturnInput {
            order_id: delivered.order.id.clone(),
            location_id: Some(loc_id.clone()),
            refund_method: ReturnRefundMethod::OriginalPayment,
            return_shipping_minor: None,
            return_shipping_name: None,
            unboxing_video_b2_key: Some("returns/videos/unbox_01.mp4".to_string()),
            items: vec![ReturnItemQtyInput {
                order_item_id: oi_id.clone(),
                quantity: 2,
                reason_id: None,
                is_remorse_return: true,
                note: Some("Size feels too loose".to_string()),
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        10_400,
    ))
    .expect("request return");
    assert_eq!(ret.restocking_fee_minor, 10_000);

    // Customer CANNOT approve or run QC themselves -> Forbidden!
    assert!(matches!(
        block_on(OrderModuleService::approve_return(
            &store,
            &sink,
            &cust_ctx,
            &ret.id,
            ret.version,
            10_420,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    let ret = block_on(OrderModuleService::approve_return(
        &store, &sink, &owner, &ret.id, ret.version, 10_450,
    ))
    .expect("approve return");

    // Brick-in-Box QC: 1 good piece + 1 damaged/fraud brick!
    let qc = block_on(OrderModuleService::receive_return_with_qc(
        &store,
        &sink,
        &owner,
        ReceiveReturnQcInput {
            return_id: ret.id.clone(),
            expected_version: ret.version,
            qc_passed: true,
            qc_notes: "1 intact unit, 1 box contained brick".to_string(),
            items: vec![QcItemOutcomeInput {
                order_item_id: oi_id,
                good_qty: 1,
                damaged_or_fraud_qty: 1,
                restock_location_id: Some(loc_id.clone()),
                inventory_item_id: Some(inv_item.id.clone()),
            }],
        },
        10_500,
    ))
    .expect("receive QC");
    assert_eq!(qc.status, ReturnStatus::Received);
    // Refund covers ONLY 1 good unit (109_000) minus 10_000 remorse fee = 99_000!
    let ord_item_total_per_unit = delivered.items.first().expect("it").totals.total_minor / 2;
    assert_eq!(qc.refund_amount_minor, ord_item_total_per_unit - 10_000);

    // Inventory increased ONLY by good_qty (+1 -> 6) with RestockReturn ledger movement!
    let avail = block_on(InventoryService::retrieve_available_quantity(
        &store,
        &owner,
        &inv_item.id,
        std::slice::from_ref(&loc_id),
    ))
    .expect("avail");
    assert_eq!(avail, 6);
    let moves = block_on(InventoryService::list_stock_movements(
        &store,
        &owner,
        &StockMovementFilter {
            inventory_item_id: Some(inv_item.id),
            ..Default::default()
        },
    ))
    .expect("movements");
    assert!(moves
        .iter()
        .any(|m| m.movement_kind == storeos_inventory::StockMovementKind::RestockReturn && m.quantity_delta == 1));

    // Process refund -> updates ReturnStatus::Refunded and order summary
    let settled = block_on(OrderModuleService::process_return_refund(
        &store,
        &sink,
        &owner,
        ProcessReturnRefundInput {
            return_id: qc.id.clone(),
            expected_version: qc.version,
            requested_refund_minor: None,
            refund_method: None,
            reference_id: Some("rfnd_rzp_001".to_string()),
            note: Some("Partial good-item payout".to_string()),
        },
        10_600,
    ))
    .expect("process return refund");
    assert_eq!(settled.status, ReturnStatus::Refunded);
    assert!(sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::ReturnReceived { received_qty: 2, .. }
    )));
}

#[test]
fn tdd_claim_replace_vs_refund_exchange_bonus_and_reorder_link() {
    let (store, sink, shop_id) = setup_full_db();
    let owner = owner_ctx(shop_id.clone());
    let cust = CustomerId::new();
    let cust_ctx = storefront_ctx(shop_id.clone(), Some(cust.clone()));

    let grp = place_prepaid_order_fixture(&store, &sink, &shop_id, cust, 80_000, 3, 20_000);
    let ord = grp.orders.first().expect("ord");
    let ord = block_on(OrderModuleService::sync_shipment_or_rto_status(
        &store,
        &sink,
        &owner,
        SyncShipmentRtoInput {
            order_id: ord.order.id.clone(),
            expected_version: ord.order.version,
            event_kind: "DELIVERED".to_string(),
            delivered_at_ms: Some(20_100),
            open_box_otp_plain: None,
        },
        20_100,
    ))
    .expect("deliver");
    let orig_payable = ord.summary.current_order_total_minor;
    let oi_id = ord.items.first().expect("item").order_item_id.clone();

    // Option A Claim::Replace writes off 1 damaged piece WITHOUT lowering customer payable total!
    let rep_claim = block_on(OrderModuleService::create_claim(
        &store,
        &sink,
        &cust_ctx,
        CreateOrderClaimInput {
            order_id: ord.order.id.clone(),
            claim_type: OrderClaimType::Replace,
            refund_method: ReturnRefundMethod::OriginalPayment,
            unboxing_video_b2_key: None,
            items: vec![ClaimItemInput {
                order_item_id: oi_id.clone(),
                reason: OrderClaimReason::Damaged,
                quantity: 1,
                is_additional_item: false,
                unit_price_minor: None,
                note: Some("Cracked sleeve".to_string()),
                evidence_b2_keys: vec!["claims/ev/img1.jpg".to_string()],
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        20_200,
    ))
    .expect("create replace claim");

    let rep_done = block_on(OrderModuleService::review_claim_outcome(
        &store,
        &sink,
        &owner,
        &rep_claim.id,
        rep_claim.version,
        true,
        None,
        20_250,
    ))
    .expect("approve replace claim");
    assert_eq!(rep_done.status, OrderClaimStatus::Replaced);

    let after_replace = block_on(OrderModuleService::get_order(&store, &owner, &ord.order.id))
        .expect("after replace");
    assert_eq!(after_replace.items.first().expect("it").written_off_quantity, 1);
    assert_eq!(after_replace.summary.current_order_total_minor, orig_payable);

    // Claim::Refund on 2nd piece DOES create RefundCredit + negative payout transaction!
    let ref_claim = block_on(OrderModuleService::create_claim(
        &store,
        &sink,
        &cust_ctx,
        CreateOrderClaimInput {
            order_id: ord.order.id.clone(),
            claim_type: OrderClaimType::Refund,
            refund_method: ReturnRefundMethod::OriginalPayment,
            unboxing_video_b2_key: None,
            items: vec![ClaimItemInput {
                order_item_id: oi_id.clone(),
                reason: OrderClaimReason::ProductionFailure,
                quantity: 1,
                is_additional_item: false,
                unit_price_minor: None,
                note: None,
                evidence_b2_keys: Vec::new(),
            }],
            no_notification: false,
            metadata: Map::new(),
        },
        20_300,
    ))
    .expect("create refund claim");

    let ref_done = block_on(OrderModuleService::review_claim_outcome(
        &store,
        &sink,
        &owner,
        &ref_claim.id,
        ref_claim.version,
        true,
        None,
        20_350,
    ))
    .expect("approve refund claim");
    assert_eq!(ref_done.status, OrderClaimStatus::Refunded);

    let after_refund_claim = block_on(OrderModuleService::get_order(&store, &owner, &ord.order.id))
        .expect("after refund claim");
    assert!(after_refund_claim.summary.current_order_total_minor < orig_payable);
    assert!(after_refund_claim.summary.refunded_total_minor > 0);

    // Exchange on 3rd piece with Admin 10% exchange bonus (1000 bps)
    block_on(OrderModuleService::update_store_policy(
        &store,
        &sink,
        &owner,
        UpdateStoreOrderPolicyInput {
            exchange_bonus_bps: Some(1_000),
            ..Default::default()
        },
        20_400,
    ))
    .expect("set 10% exchange bonus");

    let exchange = block_on(OrderModuleService::create_and_confirm_exchange(
        &store,
        &sink,
        &cust_ctx,
        CreateOrderExchangeInput {
            order_id: ord.order.id.clone(),
            location_id: None,
            inbound_items: vec![ReturnItemQtyInput {
                order_item_id: oi_id,
                quantity: 1,
                reason_id: None,
                is_remorse_return: false,
                note: None,
            }],
            outbound_items: vec![ExchangeOutboundItemInput {
                variant_id: None,
                product_id: None,
                title: "Premium Silk Jacket".to_string(),
                sku: Some("SKU-JKT".to_string()),
                quantity: 1,
                unit_price_minor: 120_000,
                tax_rate_ppm: 0,
            }],
            inbound_shipping_minor: None,
            outbound_shipping_minor: Some(0),
            allow_backorder: false,
            no_notification: false,
            metadata: Map::new(),
        },
        20_450,
    ))
    .expect("create exchange");
    assert!(exchange.exchange_bonus_minor > 0);
    assert!(exchange.difference_due_minor > 0);

    // Issue 1-click reorder link handed off cleanly to `storeos-cart`
    let link = block_on(OrderModuleService::issue_reorder_link(
        &store,
        &sink,
        &cust_ctx,
        &ord.order.id,
        "reorder_secret_9999".to_string(),
        2,
        86_400_000,
        20_500,
    ))
    .expect("issue reorder link");
    assert_eq!(link.source_order_id, ord.order.id);
    assert_eq!(link.items.len(), 1);
}
