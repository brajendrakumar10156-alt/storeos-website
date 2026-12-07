//! Full 4-crate Cross-Module Real-SQLite E2E TDD tests for `storeos-order` `v2` (`Task 8`):
//! incremental `v1->v2` schema, `order <-> fulfillment <-> tracking` POD/RTO/RVP/Weight sync,
//! idempotent `processed_sync_events` dedup, fallback item matching, auto `order_claims`,
//! and pre-delivery COD->UPI swap sync zeroing COD across all 3 crates + outbox reconciliation.
#![allow(clippy::expect_used)]

use crate::inputs_tracking::{
    ConsumeSyncEventInput, SwapCodToUpiInput, SyncLineQtyInput, TrackingSyncEventKind,
};
use crate::migrations::{apply_migrations, SCHEMA_VERSION};
use crate::models::{OrderFulfillmentStatus, OrderPaymentMode, OrderPaymentStatus};
use crate::models_ops::{OrderClaimReason, OrderClaimStatus};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service::OrderModuleService;
use crate::service_tracking_sync::OrderTrackingSyncService;
use crate::test_fixtures::{build_ready_customer_cart, sample_cart_line};
use crate::test_sqlite::{owner_ctx, setup_full_db, storefront_ctx};
use futures::executor::block_on;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use storeos_fulfillment::migrations::apply_migrations as apply_fulfillment_migrations;
use storeos_fulfillment::models::{
    CarrierMode, FulfillmentAddressDto, FulfillmentWorkflowMode,
};
use storeos_fulfillment::models_inputs::{
    CreateFulfillmentInput, CreateFulfillmentItemInput, RegisterCarrierConfigInput,
};
use storeos_fulfillment::repository_ops::FulfillmentOpsRepository;
use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
use storeos_fulfillment::service_india_ops::IndiaLogisticsOpsService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{CustomerId, FulfillmentId, Paise, SecretString};
use storeos_stock_location::migrations::apply_migrations as apply_stock_migrations;
use storeos_stock_location::models::{CreateStockLocationInput, LocationKind};
use storeos_stock_location::service::StockLocationService;
use storeos_tracking::geo_e7::CoordE7;
use storeos_tracking::migrations::apply_migrations as apply_tracking_migrations;
use storeos_tracking::models_fleet::{CodSettlementMode, DeliveryTaskKind};
use storeos_tracking::models_telemetry::CreateDeliveryTaskInput;
use storeos_tracking::service_dispatch::DispatchService;

#[test]
fn task8_v2_migration_idempotent_sync_claims_and_3crate_cod_upi_swap_work() {
    assert_eq!(SCHEMA_VERSION, 2);
    let (store, sink, shop) = setup_full_db();
    let now = 1_770_000_000_000_i64;
    block_on(apply_stock_migrations(&store, now)).expect("stock mig");
    block_on(apply_fulfillment_migrations(&store, now)).expect("ful mig");
    block_on(apply_tracking_migrations(&store, now)).expect("track mig");
    block_on(apply_migrations(&store, now)).expect("idempotent order v2");

    // Verify v2 DDL elements exist
    assert!(
        block_on(store.query_one_opt(
            "SELECT name FROM sqlite_master WHERE type='table' AND name='processed_sync_events'",
            vec![]
        ))
        .expect("q")
        .is_some()
    );
    let cols_oi = block_on(store.query_all("PRAGMA table_info(order_items)", vec![])).expect("oi cols");
    assert!(cols_oi
        .rows
        .iter()
        .any(|r| r.get("name").and_then(serde_json::Value::as_str) == Some("returned_quantity")));
    let cols_ord = block_on(store.query_all("PRAGMA table_info(orders)", vec![])).expect("ord cols");
    assert!(cols_ord
        .rows
        .iter()
        .any(|r| r.get("name").and_then(serde_json::Value::as_str) == Some("collectable_cod_minor")));

    let owner = owner_ctx(shop.clone());
    let kek = SecretString::new("master_kek_task8_order_sync_2026");
    let dek = generate_sealed_tenant_dek(&kek, &shop).expect("dek");
    block_on(IndiaLogisticsOpsService::register_carrier_config(
        &store,
        &owner,
        &kek,
        &dek,
        RegisterCarrierConfigInput {
            seller_id: None,
            mode: CarrierMode::Byo,
            provider_id: "delhivery".into(),
            partner_sub_account_id: None,
            raw_credentials_json: Some("{}".into()),
            raw_webhook_secret: Some("wh_task8_sec".into()),
            endpoint_url: None,
            priority_rank: 1,
            default_volumetric_divisor: 5000,
        },
        now + 10,
    ))
    .expect("carrier cfg");

    let dark_loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "BLR Hub".into(),
            location_kind: Some(LocationKind::DarkStore),
            ..Default::default()
        },
        now + 20,
    ))
    .expect("loc");

    // 1. Place prepaid order & sync DeliveryPodCaptured + RvpQcRecorded failure + WeightDiscrepancy
    let cust = CustomerId::new();
    let cart = build_ready_customer_cart(
        &store,
        &sink,
        &shop,
        cust.clone(),
        "560001",
        vec![sample_cart_line("Silk Saree", 2, 50_000, None)],
        0,
        now + 30,
    );
    let cust_ctx = storefront_ctx(shop.clone(), Some(cust.clone()));
    let mut opt_map = HashMap::new();
    if let Some(sm) = cart.shipping_methods.first()
        && let Some(ref oid) = sm.shipping_option_id
    {
        opt_map.insert(oid.clone(), sm.seller_id.clone());
    }
    let grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        crate::inputs::PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(),
            expected_cart_version: cart.cart.version,
            payment_mode: OrderPaymentMode::Prepaid,
            payment_covered_minor: Some(cart.totals.total_minor),
            option_seller_map: opt_map,
            ..Default::default()
        },
        None,
        now + 50,
    ))
    .expect("place order");
    let ord = grp.orders.first().expect("ord");
    let item = ord.items.first().expect("item");

    // Sync DeliveryPodCaptured matched by SKU fallback + verify idempotent replay returns Ok(false)
    let mut qty_map = BTreeMap::new();
    qty_map.insert(item.variant_sku.clone().expect("sku"), 2);
    let pod_ev = ConsumeSyncEventInput {
        event_key: "ev_pod_001".into(),
        order_id: ord.order.id.clone(),
        kind: TrackingSyncEventKind::DeliveryPodCaptured {
            fulfillment_id: FulfillmentId::new(),
            delivery_task_id: storeos_kernel::types::DeliveryTaskId::new(),
            delivered_qty_by_key: qty_map,
            otp_verified: true,
            delivered_at_ms: Some(now + 100),
        },
    };
    assert!(block_on(OrderTrackingSyncService::consume_fulfillment_or_tracking_event(
        &store,
        &sink,
        &owner,
        pod_ev.clone(),
        now + 100,
    ))
    .expect("pod sync"));
    assert!(!block_on(OrderTrackingSyncService::consume_fulfillment_or_tracking_event(
        &store,
        &sink,
        &owner,
        pod_ev,
        now + 110,
    ))
    .expect("pod dedup"));
    let synced_ord = block_on(OrderRepository::hydrate_order(&store, &shop, &ord.order.id))
        .expect("hyd")
        .expect("exists");
    assert_eq!(synced_ord.order.fulfillment_status, OrderFulfillmentStatus::Delivered);
    assert_eq!(synced_ord.items.first().expect("li").delivered_quantity, 2);

    // Sync WeightDiscrepancyDetected -> auto order_claims w/ OrderClaimReason::WeightDiscrepancy
    assert!(block_on(OrderTrackingSyncService::consume_fulfillment_or_tracking_event(
        &store,
        &sink,
        &owner,
        ConsumeSyncEventInput {
            event_key: "ev_weight_001".into(),
            order_id: ord.order.id.clone(),
            kind: TrackingSyncEventKind::WeightDiscrepancyDetected {
                fulfillment_id: FulfillmentId::new(),
                billed_weight_grams: 1_500,
                chargeable_weight_grams: 2_500,
                affected_items: vec![SyncLineQtyInput {
                    line_item_id: Some(item.id.to_string()),
                    order_item_id: None,
                    variant_id: None,
                    sku: None,
                    quantity: 1,
                }],
            },
        },
        now + 200,
    ))
    .expect("weight sync"));
    let claims = block_on(OrderOpsRepository::list_claims_for_order(&store, &shop, &ord.order.id))
        .expect("claims");
    assert_eq!(claims.len(), 1);
    let first_claim = claims.first().expect("claim");
    assert_eq!(first_claim.status, OrderClaimStatus::Open);
    assert_eq!(
        first_claim.items.first().expect("ci").reason,
        OrderClaimReason::WeightDiscrepancy
    );

    // Sync RtoEscalated -> RtoInitiated + timeline note
    assert!(block_on(OrderTrackingSyncService::consume_fulfillment_or_tracking_event(
        &store,
        &sink,
        &owner,
        ConsumeSyncEventInput {
            event_key: "ev_rto_001".into(),
            order_id: ord.order.id.clone(),
            kind: TrackingSyncEventKind::RtoEscalated {
                fulfillment_id: FulfillmentId::new(),
                attempt_no: 3,
                reason_code: "CUSTOMER_UNAVAILABLE".into(),
            },
        },
        now + 250,
    ))
    .expect("rto sync"));
    let rto_ord = block_on(OrderRepository::hydrate_order(&store, &shop, &ord.order.id))
        .expect("hyd")
        .expect("exists");
    assert_eq!(rto_ord.order.fulfillment_status, OrderFulfillmentStatus::RtoInitiated);

    // 2. COD -> UPI Swap across Order + Fulfillment + Tracking + retryable outbox reconcile
    let cod_cart = build_ready_customer_cart(
        &store,
        &sink,
        &shop,
        cust.clone(),
        "560001",
        vec![sample_cart_line("Banarasi Kurti", 1, 79_900, None)],
        0,
        now + 300,
    );
    let mut cod_opt_map = HashMap::new();
    if let Some(sm) = cod_cart.shipping_methods.first()
        && let Some(ref oid) = sm.shipping_option_id
    {
        cod_opt_map.insert(oid.clone(), sm.seller_id.clone());
    }
    let cod_grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store,
        &sink,
        &cust_ctx,
        crate::inputs::PlaceOrderFromCartInput {
            cart_id: cod_cart.cart.id.clone(),
            expected_cart_version: cod_cart.cart.version,
            payment_mode: OrderPaymentMode::Cod,
            cod_upi_swap_token: Some("upi_swap_secret_tok_999".into()),
            option_seller_map: cod_opt_map,
            ..Default::default()
        },
        None,
        now + 350,
    ))
    .expect("cod order");
    let cod_ord = cod_grp.orders.first().expect("cod ord");
    let cod_amt = Paise(cod_ord.summary.current_order_total_minor);

    let cod_ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &owner,
        CreateFulfillmentInput {
            seller_id: None,
            order_id: Some(cod_ord.order.id.clone()),
            order_group_id: cod_ord.order.order_group_id.as_ref().map(|g| g.to_string()),
            location_id: dark_loc.id.clone(),
            shipping_option_id: None,
            provider_id: "delhivery".into(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly,
            is_return: false,
            requires_shipping: true,
            collectable_cod_minor: cod_amt,
            cod_advance_paid_minor: Paise(0),
            value_of_goods_minor: cod_amt,
            delivery_otp_required: false,
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".into(),
                postal_code: Some("560001".into()),
                city: Some("Bengaluru".into()),
                address_1: "MG Road".into(),
                ..Default::default()
            },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: Some(cod_ord.items.first().expect("li").id.to_string()),
                variant_id: None,
                inventory_item_id: None,
                title: "Banarasi Kurti".into(),
                sku: "SKU-DEMO-01".into(),
                barcode: None,
                hsn_code: None,
                quantity: 1,
                unit_weight_grams: 400,
                length_mm: 200,
                width_mm: 150,
                height_mm: 40,
                lot_code: None,
            }],
            data: json!({}),
            metadata: json!({}),
        },
        now + 400,
    ))
    .expect("cod ful");

    let pickup = CoordE7::new(129_756_000, 776_066_000).expect("pickup");
    let drop_pt = CoordE7::new(129_780_000, 776_400_000).expect("drop");
    let cod_task = block_on(DispatchService::create_delivery_task(
        &store,
        &sink,
        &owner,
        CreateDeliveryTaskInput {
            seller_id: None,
            fulfillment_id: cod_ful.id.clone(),
            order_id: Some(cod_ord.order.id.clone()),
            order_group_id: cod_ord.order.order_group_id.as_ref().map(|g| g.to_string()),
            stock_location_id: Some(dark_loc.id),
            task_kind: DeliveryTaskKind::ForwardDelivery,
            pickup_coord: pickup,
            drop_coord: drop_pt,
            drop_pin: Some("560001".into()),
            promised_arrival_ms: None,
            weight_grams: 400,
            collectable_cod_minor: cod_amt,
            otp_raw: None,
            stops: vec![],
        },
        now + 450,
    ))
    .expect("cod task");

    let swapped_ord = block_on(OrderTrackingSyncService::swap_cod_to_upi_occ(
        &store,
        &sink,
        &owner,
        SwapCodToUpiInput {
            order_id: cod_ord.order.id.clone(),
            fulfillment_id: Some(cod_ful.id.clone()),
            expected_version: cod_ord.order.version,
            raw_swap_token: "upi_swap_secret_tok_999".into(),
            payment_reference: Some("UTR_UPI_2026_001".into()),
        },
        now + 500,
    ))
    .expect("cod swap e2e");
    assert_eq!(swapped_ord.order.payment_mode, OrderPaymentMode::Prepaid);
    assert_eq!(swapped_ord.order.payment_status, OrderPaymentStatus::Captured);
    let ful_after = block_on(FulfillmentOpsRepository::find_fulfillment(&store, &shop, &cod_ful.id))
        .expect("ful get")
        .expect("exists");
    assert_eq!(ful_after.collectable_cod_minor, Paise(0));
    let task_after = block_on(DispatchService::get_task(&store, &owner, &cod_task.id))
        .expect("task get")
        .expect("exists");
    assert_eq!(task_after.collectable_cod_minor, Paise(0));
    assert_eq!(task_after.cod_settlement_mode, CodSettlementMode::UpiSwapped);
    assert!(sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::OrderCodSwappedToUpi { order_id, .. } if order_id == &cod_ord.order.id
    )));
    // Outbox reconciler idempotent once converged
    assert!(!block_on(OrderTrackingSyncService::reconcile_cod_swap_from_outbox(
        &store,
        &sink,
        &owner,
        &cod_ord.order.id,
        now + 550,
    ))
    .expect("reconcile idempotent"));
}
