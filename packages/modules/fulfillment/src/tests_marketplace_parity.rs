//! Real SQLite (`rusqlite`) TDD tests for StoreOS V2 Marketplace-Parity, Multi-Parcel Rollup,
//! Carrier Lane SLA, Weight Discrepancy, RVP QC Dispute, NDR Variants & COD Swap (`Task 4`).
#![allow(clippy::expect_used)]

use crate::engine_parcel_rollup::ParcelRollupService;
use crate::migrations::apply_migrations;
use crate::models::{FulfillmentAddressDto, FulfillmentStatus, FulfillmentWorkflowMode, NdrBuyerAction};
use crate::models_inputs::{
    CreateFulfillmentInput, CreateFulfillmentItemInput, MarkFulfillmentTransitionInput,
    RegisterCarrierConfigInput, ResolveNdrBuyerInput,
};
use crate::models_tracking_v2::{
    CarrierLaneSlaInput, FulfillmentParcelStatus, ResolveRvpDisputeInput, RvpDisputeInput,
    RvpDisputeStatus, ScanAnomalyKind,
};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, webhook_ctx, RecordingEventSink, SqliteTestStore};
use crate::webhooks::TrackingWebhookProcessor;
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{
    CustomerId, FulfillmentParcelId, LocationId, OrderId, Paise, SecretString, SellerId, ShopId,
};
use storeos_stock_location::sla_calendar::WEEKLY_OFF_SUN;

#[test]
fn marketplace_parity_multi_parcel_weight_sla_rvp_dispute_and_cod_swap_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("m");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let wh_dlv = webhook_ctx(shop.clone(), "delhivery");
    let sink = RecordingEventSink::default();
    let kek = SecretString::new("master_kek_marketplace_parity_2026");
    let dek = generate_sealed_tenant_dek(&kek, &shop).expect("dek");
    let seller_a = SellerId::new();
    let seller_b = SellerId::new();

    block_on(IndiaLogisticsOpsService::register_carrier_config(
        &store, &owner, &kek, &dek,
        RegisterCarrierConfigInput {
            seller_id: None, mode: crate::models::CarrierMode::Byo, provider_id: "delhivery".into(),
            partner_sub_account_id: None, raw_credentials_json: Some("{}".into()),
            raw_webhook_secret: Some("wh_marketplace".into()), endpoint_url: None, priority_rank: 1, default_volumetric_divisor: 5000,
        },
        1_500,
    )).expect("cfg");

    let ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store, &sink, &owner,
        CreateFulfillmentInput {
            seller_id: Some(seller_a.clone()), order_id: Some(OrderId::new()), order_group_id: Some("og_m1".into()),
            location_id: LocationId::new(), shipping_option_id: None, provider_id: "delhivery".into(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly, is_return: false, requires_shipping: true,
            collectable_cod_minor: Paise(80_000), cod_advance_paid_minor: Paise(0), value_of_goods_minor: Paise(80_000),
            delivery_otp_required: true,
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".into(), postal_code: Some("560001".into()),
                city: Some("Bengaluru".into()), address_1: "HSR".into(), ..Default::default()
            },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: Some("li_m1".into()), variant_id: None, inventory_item_id: None,
                title: "Kurti".into(), sku: "KRT-M1".into(), barcode: None, hsn_code: Some("6204".into()),
                quantity: 2, unit_weight_grams: 500, length_mm: 200, width_mm: 150, height_mm: 50, lot_code: None,
            }],
            data: json!({}), metadata: json!({}),
        },
        2_000,
    )).expect("ful");
    let primary_awb = ful.awb_number.clone().expect("awb");

    // 1. Multi-parcel box 2 + canceled box 3 + tracking number correction
    let p2 = FulfillmentParcelId::new();
    let p3 = FulfillmentParcelId::new();
    for (pid, cno, trk, st) in [
        (&p2, 2_i64, "BOX2_WRONG", "PENDING"),
        (&p3, 3_i64, "BOX3_CANCEL", "CANCELED"),
    ] {
        block_on(store.exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO fulfillment_parcels (id, shop_id, fulfillment_id, case_no, length_mm, width_mm, height_mm, net_weight_grams, tare_weight_grams, gross_weight_grams, volumetric_grams, chargeable_grams, tracking_number, parcel_status, created_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, 100, 100, 50, 500, 0, 500, 100, 500, ?, ?, 2100, NULL)",
            vec![pid.as_str().into(), (&shop).into(), (&ful.id).into(), cno.into(), trk.into(), st.into()],
        )])).expect("ins parcel");
    }
    block_on(FulfillmentLifecycleService::transition_fulfillment(
        &store, &sink, &owner,
        MarkFulfillmentTransitionInput {
            fulfillment_id: ful.id.clone(), next_status: FulfillmentStatus::PickedUp,
            require_full_pack_before_ship: false, pod_signature_ref: None, pod_photo_url: None, pod_lat_e7: None, pod_lng_e7: None, delivery_otp_verified: false,
        },
        2_500,
    )).expect("pickup");

    let r1 = block_on(ParcelRollupService::record_parcel_scan(
        &store, &sink, &owner, &primary_awb, "DELIVERED", 3_000, 3_000,
    )).expect("box 1 dlvd");
    assert!(r1.parent_rolled_to_terminal.is_none());
    let f_mid = block_on(FulfillmentOpsRepository::find_fulfillment(&store, &shop, &ful.id)).expect("f").expect("s");
    assert_eq!(f_mid.status, FulfillmentStatus::PickedUp);

    let corr = block_on(ParcelRollupService::correct_parcel_tracking_number(
        &store, &owner, &ful.id, &p2, "BOX2_CORRECT", 3_100,
    )).expect("corr");
    assert_eq!(corr.parcel_status, FulfillmentParcelStatus::Pending);

    // 2. Carrier lane SLA + EDD computation + StalledInHub anomaly
    block_on(FulfillmentAnomalyService::upsert_carrier_lane_sla(
        &store, &owner,
        CarrierLaneSlaInput {
            provider_id: "delhivery".into(), origin_pin_prefix: "560".into(), dest_pin_prefix: "560".into(),
            mode: "SURFACE".into(), min_days: 1, max_days: 2, cutoff_hour_ist: 16,
        },
        3_200,
    )).expect("sla");
    let edd = block_on(FulfillmentAnomalyService::compute_fulfillment_promised_edd(
        &store, &owner, &ful.id, "560001", "560038", "delhivery", "SURFACE", 1_765_000_000_000, &[], WEEKLY_OFF_SUN, 3_300,
    )).expect("edd");
    assert!(edd > 1_765_000_000_000);
    assert!(block_on(FulfillmentAnomalyService::check_sla_breach_and_stalled(
        &store, &sink, &owner, &ful.id, edd + 86_400_000,
    )).expect("sla breach"));

    // 3. Weight discrepancy via Delhivery ShipmentData payload
    let wt_body = serde_json::to_vec(&json!({
        "ShipmentData": [{
            "Shipment": {
                "AWB": "BOX2_CORRECT",
                "ChargedWeight": "2.4",
                "Status": {"Status": "IN_TRANSIT", "StatusLocation": "Bengaluru", "Instructions": "Weight audit"}
            }
        }]
    })).expect("j");
    let wt_sig = compute_hmac_sha256_hex(b"wh_marketplace", &wt_body).expect("s");
    block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &wt_sig, 10_000, &wt_body, 10_000_000,
    )).expect("wt");
    let meta_wt = block_on(FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(&store, &shop, &ful.id)).expect("m").expect("s");
    assert_eq!(meta_wt.billed_weight_grams, Some(2_400));

    // Finish Box 2 -> excludes canceled Box 3 -> parent rolls Delivered!
    let r2 = block_on(ParcelRollupService::record_parcel_scan(
        &store, &sink, &owner, "BOX2_CORRECT", "DELIVERED", 10_010_000, 10_010_000,
    )).expect("box 2 dlvd");
    assert_eq!(r2.parent_rolled_to_terminal, Some(FulfillmentStatus::Delivered));

    // 4. RVP QC failure != arrival + Seller Dispute + Admin Resolution + Seller B isolation
    let rvp = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store, &sink, &owner,
        CreateFulfillmentInput {
            seller_id: Some(seller_a.clone()), order_id: Some(OrderId::new()), order_group_id: None,
            location_id: LocationId::new(), shipping_option_id: None, provider_id: "delhivery".into(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly, is_return: true, requires_shipping: true,
            collectable_cod_minor: Paise(0), cod_advance_paid_minor: Paise(0), value_of_goods_minor: Paise(50_000),
            delivery_otp_required: false,
            delivery_address: FulfillmentAddressDto { country_code: "IN".into(), postal_code: Some("560001".into()), address_1: "HSR".into(), ..Default::default() },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: None, variant_id: None, inventory_item_id: None, title: "Saree".into(), sku: "S1".into(),
                barcode: None, hsn_code: None, quantity: 1, unit_weight_grams: 300, length_mm: 100, width_mm: 100, height_mm: 20, lot_code: None,
            }],
            data: json!({}), metadata: json!({}),
        },
        10_020_000,
    )).expect("rvp");
    let rvp_awb = rvp.awb_number.clone().expect("rvp awb");
    let qc_body = serde_json::to_vec(&json!({
        "awb_number": rvp_awb, "status_code": "DELIVERED", "status_label": "RVP Delivered Wrong Item",
        "is_return": true, "qc_passed": false, "qc_failure_reason": "Used item returned", "event_time_ms": 10_030_000
    })).expect("j");
    let qc_sig = compute_hmac_sha256_hex(b"wh_marketplace", &qc_body).expect("s");
    block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &qc_sig, 10_030, &qc_body, 10_030_000,
    )).expect("rvp qc");
    let an_rvp = block_on(FulfillmentTrackingV2Repository::list_scan_anomalies(&store, &shop, &rvp.id)).expect("a");
    assert!(an_rvp.iter().any(|a| a.anomaly_kind == ScanAnomalyKind::RvpQcFailed));

    assert!(block_on(FulfillmentAnomalyService::submit_rvp_dispute(
        &store, &sink, &owner,
        RvpDisputeInput { fulfillment_id: rvp.id.clone(), caller_seller_id: Some(seller_b), reason: "Hijack".into(), evidence_url: None },
        10_035_000,
    )).is_err());
    let disp = block_on(FulfillmentAnomalyService::submit_rvp_dispute(
        &store, &sink, &owner,
        RvpDisputeInput { fulfillment_id: rvp.id.clone(), caller_seller_id: Some(seller_a), reason: "Unboxing video proves damaged item".into(), evidence_url: Some("https://cdn.storeos.invalid/unbox.mp4".into()) },
        10_036_000,
    )).expect("dispute");
    assert_eq!(disp.rvp_dispute_status, RvpDisputeStatus::Disputed);
    let resolved = block_on(FulfillmentAnomalyService::resolve_rvp_dispute(
        &store, &sink, &owner,
        ResolveRvpDisputeInput { fulfillment_id: rvp.id.clone(), decision: RvpDisputeStatus::ResolvedMerchantFavor, resolution_note: "Approved SPF claim".into() },
        Some(Paise(50_000)), 10_040_000,
    )).expect("resolved");
    assert_eq!(resolved.seller_payout_minor, Paise(50_000));

    // 5. All NDR Buyer Actions + Phone Masking + COD -> UPI Swap idempotency
    let f_ndr = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store, &sink, &owner,
        CreateFulfillmentInput {
            seller_id: None, order_id: Some(OrderId::new()), order_group_id: None,
            location_id: LocationId::new(), shipping_option_id: None, provider_id: "delhivery".into(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly, is_return: false, requires_shipping: true,
            collectable_cod_minor: Paise(45_000), cod_advance_paid_minor: Paise(0), value_of_goods_minor: Paise(45_000),
            delivery_otp_required: false,
            delivery_address: FulfillmentAddressDto { country_code: "IN".into(), postal_code: Some("560001".into()), address_1: "Old".into(), ..Default::default() },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: None, variant_id: None, inventory_item_id: None, title: "Watch".into(), sku: "W1".into(),
                barcode: None, hsn_code: None, quantity: 1, unit_weight_grams: 200, length_mm: 80, width_mm: 80, height_mm: 40, lot_code: None,
            }],
            data: json!({}), metadata: json!({}),
        },
        10_050_000,
    )).expect("f ndr");
    for st in [FulfillmentStatus::PickedUp, FulfillmentStatus::OutForDelivery] {
        block_on(FulfillmentLifecycleService::transition_fulfillment(
            &store, &sink, &owner,
            MarkFulfillmentTransitionInput {
                fulfillment_id: f_ndr.id.clone(), next_status: st,
                require_full_pack_before_ship: false, pod_signature_ref: None, pod_photo_url: None, pod_lat_e7: None, pod_lng_e7: None, delivery_otp_verified: false,
            },
            10_051_000,
        )).expect("adv");
    }
    let ndr_b = serde_json::to_vec(&json!({"awb_number": f_ndr.awb_number.as_deref().expect("a"), "status_code": "NDR", "status_label": "Absent", "event_time_ms": 10_052_000})).expect("j");
    let ndr_s = compute_hmac_sha256_hex(b"wh_marketplace", &ndr_b).expect("s");
    block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &ndr_s, 10_052, &ndr_b, 10_052_000,
    )).expect("ndr");
    let nrow = block_on(store.query_one_opt("SELECT id FROM ndr_events WHERE shop_id = ? AND fulfillment_id = ? LIMIT 1", vec![(&shop).into(), (&f_ndr.id).into()])).expect("q").expect("r");
    let nid = storeos_mod_common::row_typed_id(&nrow, "id").expect("nid");
    let res_phone = block_on(IndiaLogisticsOpsService::resolve_ndr_buyer_action(
        &store, &buyer,
        ResolveNdrBuyerInput { ndr_id: nid, action: NdrBuyerAction::AlternatePhone, updated_phone: Some("+919876543210".into()), updated_address: None, reschedule_date: None },
        10_053_000,
    )).expect("alt phone");
    assert_eq!(res_phone.updated_phone.as_deref(), Some("+91-XXXXXX3210"));

    assert!(block_on(FulfillmentAnomalyService::sync_cod_swapped_to_upi(&store, &owner, &f_ndr.id, 10_054_000)).expect("swap 1"));
    assert!(!block_on(FulfillmentAnomalyService::sync_cod_swapped_to_upi(&store, &owner, &f_ndr.id, 10_055_000)).expect("swap idempotent"));
    let f_swapped = block_on(FulfillmentOpsRepository::find_fulfillment(&store, &shop, &f_ndr.id)).expect("f").expect("s");
    assert_eq!(f_swapped.collectable_cod_minor, Paise(0));
}
