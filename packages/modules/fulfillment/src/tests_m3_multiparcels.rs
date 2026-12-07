//! Real SQLite (`rusqlite`) regression tests for M3 multi-parcel primary-AWB rollup
//! and terminal parcel non-regression on late webhook scans.
#![allow(clippy::expect_used)]

use crate::migrations::apply_migrations;
use crate::models::{CarrierMode, FulfillmentStatus};
use crate::models_inputs::{MarkFulfillmentTransitionInput, RegisterCarrierConfigInput};
use crate::models_tracking_v2::{FulfillmentParcelStatus, ScanAnomalyKind};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::test_sqlite::{owner_ctx, webhook_ctx, RecordingEventSink, SqliteTestStore};
use crate::tests_m3_seller_isolation::sample_ful_input;
use crate::webhooks::TrackingWebhookProcessor;
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::DomainEvent;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{FulfillmentParcelId, OrderId, SecretString, ShopId};

#[test]
fn multi_parcel_primary_awb_rollup_and_terminal_parcel_non_regression_hold() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("m");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let wh_dlv = webhook_ctx(shop.clone(), "delhivery");
    let sink = RecordingEventSink::default();
    let kek = SecretString::new("master_kek_multiparcels_2026!!!!");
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
            raw_webhook_secret: Some("sec_mp_wh".into()),
            endpoint_url: None,
            priority_rank: 1,
            default_volumetric_divisor: 5000,
        },
        1_500,
    ))
    .expect("cfg");

    let ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &owner,
        sample_ful_input("delhivery", None, Some(OrderId::new()), false),
        2_000,
    ))
    .expect("ful");
    let primary_awb = ful.awb_number.clone().expect("primary awb");

    let p2 = FulfillmentParcelId::new();
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO fulfillment_parcels (id, shop_id, fulfillment_id, case_no, length_mm, width_mm, height_mm, net_weight_grams, tare_weight_grams, gross_weight_grams, volumetric_grams, chargeable_grams, tracking_number, parcel_status, created_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, 2, 100, 100, 50, 300, 0, 300, 100, 300, 'MPBOX222', 'PENDING', 2100, NULL)",
        vec![p2.as_str().into(), (&shop).into(), (&ful.id).into()],
    )]))
    .expect("box 2");

    for st in [
        FulfillmentStatus::Picking,
        FulfillmentStatus::Packing,
        FulfillmentStatus::Packed,
        FulfillmentStatus::Manifested,
        FulfillmentStatus::PickedUp,
        FulfillmentStatus::InTransit,
    ] {
        block_on(FulfillmentLifecycleService::transition_fulfillment(
            &store,
            &sink,
            &owner,
            MarkFulfillmentTransitionInput {
                fulfillment_id: ful.id.clone(),
                next_status: st,
                require_full_pack_before_ship: false,
                pod_signature_ref: None,
                pod_photo_url: None,
                pod_lat_e7: None,
                pod_lng_e7: None,
                delivery_otp_verified: false,
            },
            2_200,
        ))
        .expect("adv");
    }

    // (b) Primary-AWB DELIVERED webhook for Box 1 must NOT mark 2-parcel fulfillment Delivered while Box 2 is PENDING.
    let b1_dlv = serde_json::to_vec(&json!({
        "awb_number": primary_awb, "status_code": "DELIVERED", "status_label": "Box 1 Delivered", "event_time_ms": 3_000_000
    }))
    .expect("j");
    let b1_sig = compute_hmac_sha256_hex(b"sec_mp_wh", &b1_dlv).expect("s");
    let b1_out = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &b1_sig, 3_000, &b1_dlv, 3_000_000,
    ))
    .expect("b1 dlv");
    assert_eq!(b1_out.normalized_status, FulfillmentStatus::InTransit);

    let f_mid = block_on(FulfillmentOpsRepository::find_fulfillment(&store, &shop, &ful.id))
        .expect("q")
        .expect("f");
    assert_eq!(f_mid.status, FulfillmentStatus::InTransit);
    assert!(f_mid.delivered_at_ms.is_none());
    assert!(!sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::ShipmentDelivered { fulfillment_id, .. } if fulfillment_id == &ful.id
    )));

    // Move Box 2 to IN_TRANSIT
    let b2_tr = serde_json::to_vec(&json!({
        "awb_number": "MPBOX222", "status_code": "IN_TRANSIT", "status_label": "Box 2 Transit", "event_time_ms": 3_010_000
    }))
    .expect("j");
    let b2_tr_sig = compute_hmac_sha256_hex(b"sec_mp_wh", &b2_tr).expect("s");
    block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &b2_tr_sig, 3_010, &b2_tr, 3_010_000,
    ))
    .expect("b2 tr");

    // (a) Late OUT_FOR_DELIVERY webhook on Box 1 must NOT regress Box 1 parcel_status from DELIVERED!
    let b1_late = serde_json::to_vec(&json!({
        "awb_number": primary_awb, "status_code": "OUT_FOR_DELIVERY", "status_label": "Late OFD", "event_time_ms": 3_020_000
    }))
    .expect("j");
    let b1_late_sig = compute_hmac_sha256_hex(b"sec_mp_wh", &b1_late).expect("s");
    let late_out = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &b1_late_sig, 3_020, &b1_late, 3_020_000,
    ))
    .expect("late ofd quarantined");
    assert_eq!(late_out.normalized_status, FulfillmentStatus::InTransit);

    let parcels =
        block_on(FulfillmentTrackingV2Repository::list_parcels_v2(&store, &shop, &ful.id)).expect("p");
    let box1 = parcels.iter().find(|p| p.parcel.case_no == 1).expect("b1");
    let box2 = parcels.iter().find(|p| p.parcel.case_no == 2).expect("b2");
    assert_eq!(box1.parcel_status, FulfillmentParcelStatus::Delivered);
    assert_eq!(box2.parcel_status, FulfillmentParcelStatus::InTransit);

    let anomalies =
        block_on(FulfillmentTrackingV2Repository::list_scan_anomalies(&store, &shop, &ful.id)).expect("an");
    assert!(anomalies.iter().any(|a| a.anomaly_kind == ScanAnomalyKind::PostDeliveryScan));

    // Finish Box 2 -> parent rolls to Delivered!
    let b2_dlv = serde_json::to_vec(&json!({
        "awb_number": "MPBOX222", "status_code": "DELIVERED", "status_label": "Box 2 Delivered", "event_time_ms": 3_030_000
    }))
    .expect("j");
    let b2_dlv_sig = compute_hmac_sha256_hex(b"sec_mp_wh", &b2_dlv).expect("s");
    let done = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &b2_dlv_sig, 3_030, &b2_dlv, 3_030_000,
    ))
    .expect("b2 dlv");
    assert_eq!(done.normalized_status, FulfillmentStatus::Delivered);
    assert!(sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::ShipmentDelivered { fulfillment_id, .. } if fulfillment_id == &ful.id
    )));
}
