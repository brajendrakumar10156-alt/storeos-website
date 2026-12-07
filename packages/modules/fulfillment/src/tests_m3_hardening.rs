//! Real SQLite (`rusqlite`) tests for M3 Atomic OCC Rollbacks and Spec §3.3 Deltas.
#![allow(clippy::expect_used)]

use crate::engine_parcel_rollup::ParcelRollupService;
use crate::migrations::apply_migrations;
use crate::models::{CarrierMode, FulfillmentStatus};
use crate::models_inputs::{
    CreatePickupManifestInput, MarkFulfillmentTransitionInput, ReconcileCodRemittanceInput,
    RegisterCarrierConfigInput,
};
use crate::models_tracking_v2::{
    FulfillmentParcelStatus, ResolveRvpDisputeInput, RvpDisputeStatus,
};
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::service_warehouse_ops::WarehouseDispatchService;
use crate::test_sqlite::{
    owner_ctx, webhook_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore,
};
use crate::tests_m3_seller_isolation::sample_ful_input;
use crate::webhooks::TrackingWebhookProcessor;
use futures::executor::block_on;
use serde_json::json;
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::DomainEvent;
use storeos_kernel::locking::{LinearizableLock, MemoryLockStore};
use storeos_kernel::security::hmac::{compute_hmac_sha256_hex, sha256_hex};
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{
    EngineError, FulfillmentParcelId, LinearizableKey, OrderId, Paise, SecretString, ShopId,
};

#[test]
fn atomic_occ_aborts_roll_back_multi_statement_batches_and_spec_deltas_pass() {
    let racer = RaceSqlStore::new(SqliteTestStore::new());
    block_on(apply_migrations(&racer.inner, 1_000)).expect("m");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let wh_dlv = webhook_ctx(shop.clone(), "delhivery");
    let wh_sr = webhook_ctx(shop.clone(), "shiprocket");
    let sink = RecordingEventSink::default();
    let kek = SecretString::new("master_kek_m3_occ_and_deltas_2026");
    let dek = generate_sealed_tenant_dek(&kek, &shop).expect("dek");

    for (prov, sec) in [("delhivery", "sec_dlv_m3"), ("shiprocket", "tok_sr_m3_secret")] {
        block_on(IndiaLogisticsOpsService::register_carrier_config(
            &racer.inner, &owner, &kek, &dek,
            RegisterCarrierConfigInput {
                seller_id: None, mode: CarrierMode::Byo, provider_id: prov.into(),
                partner_sub_account_id: None, raw_credentials_json: Some("{}".into()),
                raw_webhook_secret: Some(sec.into()), endpoint_url: None, priority_rank: 1, default_volumetric_divisor: 5000,
            },
            1_500,
        )).expect("cfg");
    }

    // 1. OCC abort rolls back parcel_status if parent fulfillment version races!
    let f_race = block_on(FulfillmentLifecycleService::create_fulfillment(
        &racer.inner, &sink, &owner,
        sample_ful_input("delhivery", None, Some(OrderId::new()), false),
        2_000,
    )).expect("f race");
    racer.arm_once(SqlStmt::new(
        "UPDATE fulfillments SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&f_race.id).into()],
    ));
    assert!(block_on(ParcelRollupService::record_parcel_scan(
        &racer, &sink, &owner, f_race.awb_number.as_deref().expect("a"), "DELIVERED", 2_100, 2_100,
    )).is_err());
    let p_after = block_on(FulfillmentTrackingV2Repository::list_parcels_v2(&racer.inner, &shop, &f_race.id))
        .expect("p after").into_iter().next().expect("p1");
    assert_eq!(p_after.parcel_status, FulfillmentParcelStatus::Pending);

    // 2. OCC abort on create_pickup_manifest + resolve_rvp_dispute + reconcile_cod_remittance
    racer.arm_once(SqlStmt::new(
        "UPDATE fulfillments SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&f_race.id).into()],
    ));
    assert!(block_on(WarehouseDispatchService::create_pickup_manifest(
        &racer, &sink, &owner,
        CreatePickupManifestInput {
            seller_id: None, location_id: f_race.location_id.clone(), provider_id: "delhivery".into(),
            manifest_number: "MAN-RACE".into(), dock_code: None, transporter_id: None,
            driver_name: None, driver_phone: None, vehicle_no: None, max_weight_grams: None,
            fulfillment_ids: vec![f_race.id.clone()],
        },
        2_200,
    )).is_err());
    assert!(block_on(racer.inner.query_one_opt(
        "SELECT id FROM pickup_manifests WHERE shop_id = ? AND manifest_number = 'MAN-RACE'",
        vec![(&shop).into()],
    )).expect("q").is_none(), "manifest insert must roll back on OCC abort");

    racer.arm_once(SqlStmt::new(
        "UPDATE fulfillments SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&f_race.id).into()],
    ));
    assert!(block_on(FulfillmentAnomalyService::resolve_rvp_dispute(
        &racer, &sink, &owner,
        ResolveRvpDisputeInput {
            fulfillment_id: f_race.id.clone(), decision: RvpDisputeStatus::ResolvedCourierFavor,
            resolution_note: "Race".into(),
        },
        None, 2_300,
    )).is_err());

    let f_dlv = block_on(FulfillmentLifecycleService::create_fulfillment(
        &racer.inner, &sink, &owner,
        sample_ful_input("delhivery", None, Some(OrderId::new()), false),
        2_400,
    )).expect("f dlv");
    for st in [
        FulfillmentStatus::Picking, FulfillmentStatus::Packing, FulfillmentStatus::Packed,
        FulfillmentStatus::Manifested, FulfillmentStatus::PickedUp, FulfillmentStatus::OutForDelivery,
        FulfillmentStatus::Delivered,
    ] {
        block_on(FulfillmentLifecycleService::transition_fulfillment(
            &racer.inner, &sink, &owner,
            MarkFulfillmentTransitionInput {
                fulfillment_id: f_dlv.id.clone(), next_status: st,
                require_full_pack_before_ship: false, pod_signature_ref: Some("SIG-1".into()),
                pod_photo_url: Some("https://cdn.storeos.invalid/pod.jpg".into()),
                pod_lat_e7: Some(129_715_987), pod_lng_e7: Some(775_945_627),
                delivery_otp_verified: true,
            },
            2_500,
        )).expect("step");
    }
    let ev_row = block_on(racer.inner.query_one_opt(
        "SELECT pod_lat_e7, pod_lng_e7 FROM shipment_tracking_events WHERE shop_id = ? AND fulfillment_id = ? AND status_code = 'DELIVERED' LIMIT 1",
        vec![(&shop).into(), (&f_dlv.id).into()],
    )).expect("q").expect("pod row");
    assert_eq!(storeos_mod_common::row_opt_i64(&ev_row, "pod_lat_e7"), Some(129_715_987));
    assert_eq!(storeos_mod_common::row_opt_i64(&ev_row, "pod_lng_e7"), Some(775_945_627));

    racer.arm_once(SqlStmt::new(
        "UPDATE fulfillments SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&f_dlv.id).into()],
    ));
    assert!(block_on(IndiaLogisticsOpsService::reconcile_cod_remittance(
        &racer, &sink, &owner,
        ReconcileCodRemittanceInput {
            provider_id: "delhivery".into(), crf_id: "CRF-RACE".into(), bank_utr: "UTR1".into(),
            remitted_at_ms: 2_600, fulfillment_ids: vec![f_dlv.id.clone()],
            gross_cod_minor: Paise(30_000), freight_deducted_minor: Paise(1_000),
            cod_fee_deducted_minor: Paise(0), rto_charge_deducted_minor: Paise(0),
            net_remitted_minor: Paise(29_000),
        },
        2_600,
    )).is_err());
    assert!(block_on(racer.inner.query_one_opt(
        "SELECT id FROM cod_remittance_batches WHERE shop_id = ? AND crf_id = 'CRF-RACE'",
        vec![(&shop).into()],
    )).expect("q").is_none(), "CRF batch insert must roll back on OCC abort");

    // 3. RtoEscalated emission on manual transition_fulfillment_for_seller -> RtoInitiated
    let f_rto = block_on(FulfillmentLifecycleService::create_fulfillment(
        &racer.inner, &sink, &owner,
        sample_ful_input("shiprocket", None, Some(OrderId::new()), false),
        3_000,
    )).expect("f rto");
    for st in [
        FulfillmentStatus::Picking, FulfillmentStatus::Packing, FulfillmentStatus::Packed,
        FulfillmentStatus::Manifested, FulfillmentStatus::PickedUp, FulfillmentStatus::OutForDelivery,
        FulfillmentStatus::RtoInitiated,
    ] {
        block_on(FulfillmentLifecycleService::transition_fulfillment_for_seller(
            &racer.inner, &sink, &owner, None,
            MarkFulfillmentTransitionInput {
                fulfillment_id: f_rto.id.clone(), next_status: st,
                require_full_pack_before_ship: false, pod_signature_ref: None,
                pod_photo_url: None, pod_lat_e7: None, pod_lng_e7: None, delivery_otp_verified: false,
            },
            3_100,
        )).expect("rto step");
    }
    assert!(sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::RtoEscalated { fulfillment_id, .. } if fulfillment_id == &f_rto.id
    )), "RtoEscalated must emit on RtoInitiated");

    // 4. Child parcel_id in shipment_tracking_events, NSLCode, header auto-auth, SSRF POD/QC reject, hub_name dedup & LinearizableLock
    let child_pid = FulfillmentParcelId::new();
    block_on(racer.inner.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO fulfillment_parcels (id, shop_id, fulfillment_id, case_no, length_mm, width_mm, height_mm, net_weight_grams, tare_weight_grams, gross_weight_grams, volumetric_grams, chargeable_grams, tracking_number, parcel_status, created_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, 2, 100, 100, 50, 200, 0, 200, 100, 200, 'SRBOX222', 'PENDING', 3150, NULL)",
        vec![(&child_pid).into(), (&shop).into(), (&f_rto.id).into()],
    )])).expect("child parcel");
    let sr_headers = BTreeMap::from([
        ("X-Api-Key".to_string(), "tok_sr_m3_secret".to_string()),
        ("X-Webhook-Timestamp".to_string(), "4000".to_string()),
    ]);
    let sr_body = serde_json::to_vec(&json!({
        "awb": "SRBOX222", "status_code": "RTO_IN_TRANSIT", "hub": "BLR-HUB", "event_time_ms": 4_000_000
    })).expect("j");
    let locks = MemoryLockStore::new();
    let sr_out = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook_with_headers(
        &racer.inner, &sink, Some(&locks), &wh_sr, Some(&kek), Some(&dek),
        "shiprocket", &sr_headers, &sr_body, 4_000_000,
    )).expect("sr headers");
    assert!(!sr_out.deduped_noop);
    let pid_row = block_on(racer.inner.query_one_opt(
        "SELECT parcel_id FROM shipment_tracking_events WHERE shop_id = ? AND awb_number = 'SRBOX222' LIMIT 1",
        vec![(&shop).into()],
    )).expect("q").expect("ev");
    assert_eq!(storeos_mod_common::row_opt_str(&pid_row, "parcel_id").as_deref(), Some(child_pid.as_str()));

    let f_dlv_wh = block_on(FulfillmentLifecycleService::create_fulfillment(
        &racer.inner, &sink, &owner,
        sample_ful_input("delhivery", None, Some(OrderId::new()), false),
        4_100,
    )).expect("f dlv wh");
    for st in [
        FulfillmentStatus::Picking, FulfillmentStatus::Packing, FulfillmentStatus::Packed,
        FulfillmentStatus::Manifested, FulfillmentStatus::PickedUp, FulfillmentStatus::OutForDelivery,
    ] {
        block_on(FulfillmentLifecycleService::transition_fulfillment(
            &racer.inner, &sink, &owner,
            MarkFulfillmentTransitionInput {
                fulfillment_id: f_dlv_wh.id.clone(), next_status: st,
                require_full_pack_before_ship: false, pod_signature_ref: None, pod_photo_url: None,
                pod_lat_e7: None, pod_lng_e7: None, delivery_otp_verified: false,
            },
            4_150,
        )).expect("adv");
    }
    let dlv_awb = f_dlv_wh.awb_number.clone().expect("awb");
    let nsl_body = serde_json::to_vec(&json!({
        "awb_number": dlv_awb, "status_code": "NDR", "NSLCode": "NSL-DOOR-LOCKED",
        "hub_name": "DEL-HUB-1", "event_time_ms": 4_200_000
    })).expect("j");
    let nsl_sig = compute_hmac_sha256_hex(b"sec_dlv_m3", &nsl_body).expect("sig");
    let dlv_headers = BTreeMap::from([
        ("X-Webhook-Signature".to_string(), format!("sha256={nsl_sig}")),
        ("X-Webhook-Timestamp".to_string(), "4200".to_string()),
    ]);
    let dedup_pre_hash = sha256_hex(
        format!("delhivery|{dlv_awb}|NDR_PENDING|4200000|DEL-HUB-1").as_bytes(),
    );
    let pre_key = LinearizableKey::TrackingWebhookDedup {
        shop_id: shop.clone(), provider: "delhivery".into(), dedup_key: dedup_pre_hash,
    }.to_scoped_key().expect("key");
    assert!(block_on(locks.set_nx_once(&pre_key, 300)).expect("claim"));
    let lock_dedup = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook_with_headers(
        &racer.inner, &sink, Some(&locks), &wh_dlv, Some(&kek), Some(&dek),
        "delhivery", &dlv_headers, &nsl_body, 4_200_000,
    )).expect("deduped by lock");
    assert!(lock_dedup.deduped_noop);
    block_on(locks.release_nx_once(&pre_key)).expect("release");

    let nsl_ok = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook_with_headers(
        &racer.inner, &sink, Some(&locks), &wh_dlv, Some(&kek), Some(&dek),
        "delhivery", &dlv_headers, &nsl_body, 4_200_000,
    )).expect("nsl ok");
    assert!(!nsl_ok.deduped_noop && nsl_ok.ndr_created);
    let ndr_row = block_on(racer.inner.query_one_opt(
        "SELECT reason_code FROM ndr_events WHERE shop_id = ? AND fulfillment_id = ? LIMIT 1",
        vec![(&shop).into(), (&f_dlv_wh.id).into()],
    )).expect("q").expect("ndr");
    assert_eq!(storeos_mod_common::row_opt_str(&ndr_row, "reason_code").as_deref(), Some("NSL-DOOR-LOCKED"));

    for (field, bad_url) in [
        ("pod_photo_url", "http://127.0.0.1:8080/pod.jpg"),
        ("qc_image_url", "http://169.254.169.254/qc.jpg"),
    ] {
        let mut obj = json!({"awb_number": dlv_awb, "status_code": "OUT_FOR_DELIVERY", "event_time_ms": 4_210_000});
        if let Some(map) = obj.as_object_mut() {
            map.insert(field.to_string(), json!(bad_url));
        }
        let b = serde_json::to_vec(&obj).expect("j");
        let s = compute_hmac_sha256_hex(b"sec_dlv_m3", &b).expect("s");
        assert!(matches!(
            block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
                &racer.inner, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &s, 4_210, &b, 4_210_000,
            )),
            Err(EngineError::Validation { .. })
        ), "SSRF URL in {field} must fail closed");
    }
}
