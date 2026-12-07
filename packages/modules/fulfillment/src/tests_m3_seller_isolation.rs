//! Real SQLite (`rusqlite`) tests for M3 Builder Note 2 Seller & Ownership Isolation.
#![allow(clippy::expect_used)]

use crate::engine_parcel_rollup::ParcelRollupService;
use crate::migrations::apply_migrations;
use crate::models::{FulfillmentAddressDto, FulfillmentStatus, FulfillmentWorkflowMode, NdrBuyerAction};
use crate::models_inputs::{
    BookCarrierAwbInput, CreateFulfillmentInput, CreateFulfillmentItemInput,
    MarkFulfillmentTransitionInput, RecordPackingSlipInput, ResolveNdrBuyerInput,
};
use crate::models_logistics::PackingSlipLine;
use crate::models_tracking_v2::{RecordScanAnomalyInput, ScanAnomalyKind, ScanAnomalySeverity};
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::service_warehouse_ops::WarehouseDispatchService;
use crate::test_sqlite::{owner_ctx, packer_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use crate::tracking_links::{IssueTrackingLinkInput, TrackingLinkService};
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    CustomerId, EngineError, LocationId, NdrEventId, OrderId, Paise, SellerId, ShopId,
};
use storeos_stock_location::sla_calendar::WEEKLY_OFF_SUN;

pub(crate) fn sample_ful_input(
    provider: &str,
    seller: Option<SellerId>,
    order_id: Option<OrderId>,
    is_return: bool,
) -> CreateFulfillmentInput {
    CreateFulfillmentInput {
        seller_id: seller,
        order_id,
        order_group_id: Some("og_m3_test".to_string()),
        location_id: LocationId::new(),
        shipping_option_id: None,
        provider_id: provider.to_string(),
        workflow_mode: FulfillmentWorkflowMode::ThreeStepPickPackShip,
        is_return,
        requires_shipping: true,
        collectable_cod_minor: Paise(30_000),
        cod_advance_paid_minor: Paise(0),
        value_of_goods_minor: Paise(30_000),
        delivery_otp_required: true,
        delivery_address: FulfillmentAddressDto {
            country_code: "IN".to_string(),
            postal_code: Some("560001".to_string()),
            city: Some("Bengaluru".to_string()),
            address_1: "MG Road".to_string(),
            ..Default::default()
        },
        items: vec![CreateFulfillmentItemInput {
            line_item_id: Some("li_m3".to_string()),
            variant_id: None,
            inventory_item_id: None,
            title: "Kurtis".to_string(),
            sku: "KRT-M3".to_string(),
            barcode: None,
            hsn_code: Some("6204".to_string()),
            quantity: 2,
            unit_weight_grams: 400,
            length_mm: 200,
            width_mm: 150,
            height_mm: 40,
            lot_code: None,
        }],
        data: json!({}),
        metadata: json!({}),
    }
}

#[test]
fn builder_note_2_seller_and_ownership_isolation_guards_enforce_not_found() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("m");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let packer = packer_ctx(shop.clone());
    let sink = RecordingEventSink::default();
    let seller_a = SellerId::new();
    let seller_b = SellerId::new();
    let oid = OrderId::new();

    let ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &owner,
        sample_ful_input("delhivery", Some(seller_a.clone()), Some(oid.clone()), false),
        2_000,
    ))
    .expect("ful");
    let item_id = ful.items.first().expect("item").id.as_str().to_string();
    let parcels =
        block_on(FulfillmentTrackingV2Repository::list_parcels_v2(&store, &shop, &ful.id))
            .expect("parcels");
    let parcel_id = parcels.first().expect("p1").parcel.id.clone();

    assert!(matches!(
        block_on(WarehouseDispatchService::record_packing_slip_for_seller(
            &store, &sink, &packer, Some(&seller_b),
            RecordPackingSlipInput {
                fulfillment_id: ful.id.clone(), slip_number: "PS-X".into(),
                from_case_no: 1, to_case_no: 1, gross_weight_grams: None,
                items: vec![PackingSlipLine { fulfillment_item_id: item_id.clone(), sku: "KRT-M3".into(), packed_qty: 1, net_weight_grams: 400 }],
            },
            2_100,
        )),
        Err(EngineError::NotFound { .. })
    ));
    block_on(WarehouseDispatchService::record_packing_slip_for_seller(
        &store, &sink, &packer, Some(&seller_a),
        RecordPackingSlipInput {
            fulfillment_id: ful.id.clone(), slip_number: "PS-OK".into(),
            from_case_no: 1, to_case_no: 1, gross_weight_grams: None,
            items: vec![PackingSlipLine { fulfillment_item_id: item_id, sku: "KRT-M3".into(), packed_qty: 2, net_weight_grams: 800 }],
        },
        2_150,
    )).expect("seller A pack");

    assert!(matches!(
        block_on(IndiaLogisticsOpsService::book_carrier_awb_for_seller(
            &store, &owner, Some(&seller_b),
            BookCarrierAwbInput {
                fulfillment_id: ful.id.clone(), awb_number: Some("AWBNEW111".into()),
                tracking_url: None, label_url: None, carrier_name: None,
                freight_cost_minor: Paise(1_000), platform_fee_minor: Paise(100),
                ewb_number: None, eway_status: None,
            },
            2_200,
        )),
        Err(EngineError::NotFound { .. })
    ));
    block_on(IndiaLogisticsOpsService::book_carrier_awb_for_seller(
        &store, &owner, Some(&seller_a),
        BookCarrierAwbInput {
            fulfillment_id: ful.id.clone(), awb_number: Some("AWBNEW111".into()),
            tracking_url: None, label_url: None, carrier_name: Some("Delhivery".into()),
            freight_cost_minor: Paise(1_000), platform_fee_minor: Paise(100),
            ewb_number: None, eway_status: None,
        },
        2_250,
    )).expect("seller A book awb");

    assert!(matches!(
        block_on(ParcelRollupService::correct_parcel_tracking_number_for_seller(
            &store, &owner, Some(&seller_b), &ful.id, &parcel_id, "PARCELNEW1", 2_300,
        )),
        Err(EngineError::NotFound { .. })
    ));
    block_on(ParcelRollupService::correct_parcel_tracking_number_for_seller(
        &store, &owner, Some(&seller_a), &ful.id, &parcel_id, "PARCELNEW1", 2_310,
    )).expect("seller A correct parcel");

    assert!(matches!(
        block_on(ParcelRollupService::record_parcel_scan_for_seller(
            &store, &sink, &owner, Some(&seller_b), "PARCELNEW1", "PICKED_UP", 2_320, 2_320,
        )),
        Err(EngineError::NotFound { .. })
    ));
    block_on(ParcelRollupService::record_parcel_scan_for_seller(
        &store, &sink, &owner, Some(&seller_a), "PARCELNEW1", "PICKED_UP", 2_330, 2_330,
    )).expect("seller A parcel scan");

    assert!(matches!(
        block_on(FulfillmentAnomalyService::compute_fulfillment_promised_edd_for_seller(
            &store, &owner, Some(&seller_b), &ful.id, "560001", "560038", "delhivery", "SURFACE",
            1_765_000_000_000, &[], WEEKLY_OFF_SUN, 2_340,
        )),
        Err(EngineError::NotFound { .. })
    ));
    block_on(FulfillmentAnomalyService::compute_fulfillment_promised_edd_for_seller(
        &store, &owner, Some(&seller_a), &ful.id, "560001", "560038", "delhivery", "SURFACE",
        1_765_000_000_000, &[], WEEKLY_OFF_SUN, 2_350,
    )).expect("seller A edd");

    assert!(matches!(
        block_on(FulfillmentAnomalyService::record_scan_anomaly(
            &store, &sink, &owner,
            RecordScanAnomalyInput {
                fulfillment_id: ful.id.clone(), caller_seller_id: Some(seller_b.clone()),
                tracking_event_id: None, anomaly_kind: ScanAnomalyKind::MisroutedHub,
                severity: ScanAnomalySeverity::Warning, details_json: "{\"hub\":\"HYD\"}".into(),
                billed_weight_grams: None, chargeable_grams: None,
            },
            2_360,
        )),
        Err(EngineError::NotFound { .. })
    ));
    let anom = block_on(FulfillmentAnomalyService::record_scan_anomaly(
        &store, &sink, &owner,
        RecordScanAnomalyInput {
            fulfillment_id: ful.id.clone(), caller_seller_id: Some(seller_a.clone()),
            tracking_event_id: None, anomaly_kind: ScanAnomalyKind::MisroutedHub,
            severity: ScanAnomalySeverity::Warning, details_json: "{\"hub\":\"HYD\"}".into(),
            billed_weight_grams: None, chargeable_grams: None,
        },
        2_370,
    )).expect("seller A anomaly");
    assert_eq!(anom.anomaly_kind, ScanAnomalyKind::MisroutedHub);

    let secret = b"tracking_link_secret_m3_32bytes!";
    let link = block_on(TrackingLinkService::issue_tracking_link(
        &store, &owner, secret,
        IssueTrackingLinkInput {
            order_id: oid.clone(), order_group_id: Some("og_m3_test".into()),
            fulfillment_id: Some(ful.id.clone()), caller_seller_id: Some(seller_a.clone()), ttl_secs: 600,
        },
        2_400,
    )).expect("issue link");
    assert!(matches!(
        block_on(TrackingLinkService::revoke_tracking_link_for_seller(
            &store, &owner, Some(&seller_b), &link.id, 2_410,
        )),
        Err(EngineError::NotFound { .. })
    ));
    block_on(TrackingLinkService::revoke_tracking_link_for_seller(
        &store, &owner, Some(&seller_a), &link.id, 2_420,
    )).expect("seller A revoke link");

    let ful_c = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store, &sink, &owner,
        sample_ful_input("delhivery", Some(seller_a.clone()), Some(oid.clone()), false),
        2_500,
    )).expect("ful cancel");
    assert!(matches!(
        block_on(FulfillmentLifecycleService::cancel_fulfillment_for_seller(
            &store, &owner, Some(&seller_b), &ful_c.id, 2_510,
        )),
        Err(EngineError::NotFound { .. })
    ));
    let canceled = block_on(FulfillmentLifecycleService::cancel_fulfillment_for_seller(
        &store, &owner, Some(&seller_a), &ful_c.id, 2_520,
    )).expect("seller A cancel");
    assert_eq!(canceled.status, FulfillmentStatus::Canceled);

    let ful_ndr = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store, &sink, &owner,
        sample_ful_input("delhivery", Some(seller_a.clone()), Some(oid.clone()), false),
        2_600,
    )).expect("ful ndr");
    for st in [FulfillmentStatus::Picking, FulfillmentStatus::Packing, FulfillmentStatus::Packed, FulfillmentStatus::Manifested, FulfillmentStatus::PickedUp, FulfillmentStatus::OutForDelivery, FulfillmentStatus::NdrPending] {
        block_on(FulfillmentLifecycleService::transition_fulfillment(
            &store, &sink, &owner,
            MarkFulfillmentTransitionInput {
                fulfillment_id: ful_ndr.id.clone(), next_status: st,
                require_full_pack_before_ship: false, pod_signature_ref: None, pod_photo_url: None,
                pod_lat_e7: None, pod_lng_e7: None, delivery_otp_verified: false,
            },
            2_610,
        )).expect("advance ndr");
    }
    let nid = NdrEventId::new();
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO ndr_events (id, shop_id, fulfillment_id, awb_number, attempt_no, reason_code, reason_text, ndr_status, created_at_ms, updated_at_ms)
         VALUES (?, ?, ?, ?, 1, 'LOCKED', 'Locked', 'OPEN', 2620, 2620)",
        vec![(&nid).into(), (&shop).into(), (&ful_ndr.id).into(), ful_ndr.awb_number.as_deref().unwrap_or("AWB").into()],
    )])).expect("ins ndr");

    let guest = storefront_ctx(shop.clone(), None);
    let buyer = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let ndr_in = ResolveNdrBuyerInput {
        ndr_id: nid, action: NdrBuyerAction::DeliverTomorrow,
        updated_phone: None, updated_address: None, reschedule_date: Some("2026-12-08".into()),
    };
    assert!(matches!(
        block_on(IndiaLogisticsOpsService::resolve_ndr_buyer_action_for_caller(
            &store, &guest, None, Some(&oid), ndr_in.clone(), 2_630,
        )),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        block_on(IndiaLogisticsOpsService::resolve_ndr_buyer_action_for_caller(
            &store, &owner, Some(&seller_b), None, ndr_in.clone(), 2_635,
        )),
        Err(EngineError::NotFound { .. })
    ));
    assert!(matches!(
        block_on(IndiaLogisticsOpsService::resolve_ndr_buyer_action_for_caller(
            &store, &buyer, None, Some(&OrderId::new()), ndr_in.clone(), 2_640,
        )),
        Err(EngineError::NotFound { .. })
    ));
    let link_ndr = block_on(TrackingLinkService::issue_tracking_link(
        &store, &owner, secret,
        IssueTrackingLinkInput {
            order_id: oid, order_group_id: None, fulfillment_id: Some(ful_ndr.id),
            caller_seller_id: Some(seller_a), ttl_secs: 600,
        },
        2_650,
    )).expect("ndr link");
    let acted = block_on(IndiaLogisticsOpsService::resolve_ndr_buyer_action_by_token(
        &store, &buyer, secret, &link_ndr.raw_token, ndr_in, 2_660,
    )).expect("ndr via token");
    assert_eq!(acted.ndr_status, "ACTIONED");
}
