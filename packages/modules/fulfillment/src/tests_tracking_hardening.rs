//! Real SQLite (`rusqlite`) TDD tests for StoreOS V2 Fulfillment Tracking Hardening (`Task 3 + Task 4`).
#![allow(clippy::expect_used)]

use crate::migrations::{apply_migrations, SCHEMA_VERSION};
use crate::models::{CarrierMode, FulfillmentAddressDto, FulfillmentStatus, FulfillmentWorkflowMode, NdrBuyerAction};
use crate::models_inputs::{
    CreateFulfillmentInput, CreateFulfillmentItemInput, MarkFulfillmentTransitionInput,
    RegisterCarrierConfigInput,
};
use crate::models_logistics::TrackingEventDto;
use crate::models_tracking_v2::{ProviderTrackInput, ScanAnomalyKind, WebhookAuthMode};
use crate::provider_traits::CarrierSecurityCoordinator;
use crate::providers_builtin::{resolve_fulfillment_provider, IndiaCarrierAdapter};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::test_sqlite::{
    owner_ctx, storefront_ctx, webhook_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore,
};
use crate::tracking_links::{IssueTrackingLinkInput, TrackingLinkService};
use crate::webhooks::TrackingWebhookProcessor;
use futures::executor::block_on;
use serde_json::json;
use std::str::FromStr;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::rbac_filter::redact_terminal_tracking_json;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{
    CustomerId, EngineError, FulfillmentParcelId, LocationId, OrderId, Paise, SecretString,
    SellerId, ShopId,
};

#[test]
fn task3_v2_schema_parcel_awb_lookup_and_fetch_tracking_work() {
    assert_eq!(SCHEMA_VERSION, 2);
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("v2 schema");
    block_on(apply_migrations(&store, 2_000)).expect("v2 idempotent");

    for tbl in ["tracking_links", "scan_anomalies", "carrier_lane_slas"] {
        assert!(store.table_exists(tbl), "expected table {tbl}");
    }

    // Check backward-compatible + new NdrBuyerAction enum variants
    for variant in [
        "DELIVER_TOMORROW",
        "REATTEMPT_SAME_ADDRESS",
        "UPDATE_ADDRESS_AND_PHONE",
        "UPDATE_ADDRESS",
        "ALTERNATE_PHONE",
        "CANCEL_TO_RTO",
    ] {
        assert!(
            NdrBuyerAction::from_str(variant).is_ok(),
            "missing NdrBuyerAction variant {variant}"
        );
    }

    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sink = RecordingEventSink::default();
    let ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &owner,
        CreateFulfillmentInput {
            seller_id: None,
            order_id: None,
            order_group_id: Some("og_split_01".to_string()),
            location_id: LocationId::new(),
            shipping_option_id: None,
            provider_id: "delhivery".to_string(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly,
            is_return: false,
            requires_shipping: true,
            collectable_cod_minor: Paise(50_000),
            cod_advance_paid_minor: Paise(0),
            value_of_goods_minor: Paise(50_000),
            delivery_otp_required: true,
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".to_string(),
                postal_code: Some("560001".to_string()),
                city: Some("Bengaluru".to_string()),
                address_1: "MG Road".to_string(),
                ..Default::default()
            },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: Some("li_1".to_string()),
                variant_id: None,
                inventory_item_id: None,
                title: "Kurta".to_string(),
                sku: "KRT-01".to_string(),
                barcode: None,
                hsn_code: Some("6204".to_string()),
                quantity: 2,
                unit_weight_grams: 300,
                length_mm: 200,
                width_mm: 150,
                height_mm: 40,
                lot_code: None,
            }],
            data: json!({}),
            metadata: json!({}),
        },
        5_000,
    ))
    .expect("create fulfillment");
    let primary_awb = ful.awb_number.clone().expect("primary awb");

    // Primary AWB hit returns (fulfillment, None)
    let hit_primary = block_on(FulfillmentOpsRepository::find_fulfillment_by_awb_or_parcel(
        &store,
        &shop,
        &primary_awb,
    ))
    .expect("lookup")
    .expect("primary hit");
    assert_eq!(hit_primary.0.id, ful.id);
    assert!(hit_primary.1.is_none());

    // Insert child box 2 in fulfillment_parcels with its own child tracking number
    let parcel2_id = FulfillmentParcelId::new();
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO fulfillment_parcels (id, shop_id, fulfillment_id, case_no, length_mm, width_mm, height_mm, net_weight_grams, tare_weight_grams, gross_weight_grams, volumetric_grams, chargeable_grams, tracking_number, parcel_status, created_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, 2, 200, 150, 40, 300, 50, 350, 240, 350, 'DLVBOX2999', 'PENDING', 5001, NULL)",
        vec![parcel2_id.as_str().into(), shop.as_str().into(), ful.id.as_str().into()],
    )]))
    .expect("insert box 2");

    let hit_parcel = block_on(FulfillmentOpsRepository::find_fulfillment_by_awb_or_parcel(
        &store,
        &shop,
        "DLVBOX2999",
    ))
    .expect("lookup parcel")
    .expect("parcel hit");
    assert_eq!(hit_parcel.0.id, ful.id);
    assert_eq!(hit_parcel.1, Some(parcel2_id));

    // v2 meta defaults clean
    let meta = block_on(FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(
        &store, &shop, &ful.id,
    ))
    .expect("v2 meta q")
    .expect("v2 meta exists");
    assert_eq!(meta.max_ndr_attempts, 3);
    assert!(!meta.sla_breached);

    // fetch_tracking works on built-in provider and rejects SSRF loopback endpoint URLs
    let adapter = IndiaCarrierAdapter::for_provider("delhivery").expect("delhivery");
    let coord = CarrierSecurityCoordinator::new();
    let track_out = block_on(coord.fetch_tracking_guarded(
        &shop,
        &adapter,
        &ProviderTrackInput {
            awb_number: primary_awb.clone(),
            provider_id: "delhivery".to_string(),
            endpoint_url: Some("https://track.delhivery.com/api/v1/packages/json".to_string()),
            now_secs: 10,
            correlation_id: Some("corr-1".to_string()),
        },
    ))
    .expect("guarded fetch_tracking");
    assert_eq!(track_out.awb_number, primary_awb);
    assert!(!track_out.scans.is_empty());

    let ssrf_err = block_on(coord.fetch_tracking_guarded(
        &shop,
        &adapter,
        &ProviderTrackInput {
            awb_number: primary_awb,
            provider_id: "delhivery".to_string(),
            endpoint_url: Some("http://127.0.0.1:8080/internal".to_string()),
            now_secs: 11,
            correlation_id: None,
        },
    ));
    assert!(ssrf_err.is_err(), "SSRF loopback URL must fail closed");

    let manual = resolve_fulfillment_provider("manual_default").expect("manual");
    let manual_out = block_on(manual.fetch_tracking(&ProviderTrackInput {
        awb_number: "MAN-123456".to_string(),
        provider_id: "manual_default".to_string(),
        endpoint_url: None,
        now_secs: 12,
        correlation_id: None,
    }))
    .expect("manual track");
    assert_eq!(manual_out.awb_number, "MAN-123456");

    let _ = TrackingEventDto {
        id: storeos_kernel::types::TrackingEventId::new(),
        fulfillment_id: ful.id,
        awb_number: "DLVBOX2999".to_string(),
        status_code: "PICKED_UP".to_string(),
        status_label: "Picked Up".to_string(),
        location_city: "Bengaluru".to_string(),
        hub_name: "BLR Hub".to_string(),
        remarks: String::new(),
        is_return: false,
        delivery_otp_verified: false,
        qc_passed: None,
        qc_image_url: None,
        qc_failure_reason: None,
        event_time_ms: 6_000,
    };
}

#[test]
fn task4_fail_closed_webhooks_anomalies_ndr_escalation_token_and_occ_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("m");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let wh_dlv = webhook_ctx(shop.clone(), "delhivery");
    let wh_sr = webhook_ctx(shop.clone(), "shiprocket");
    let sink = RecordingEventSink::default();
    let kek = SecretString::new("master_kek_tracking_hardening_2026");
    let dek = generate_sealed_tenant_dek(&kek, &shop).expect("dek");

    let oid = OrderId::new();
    let seller_a = SellerId::new();
    let seller_b = SellerId::new();
    let make_ful = |prov: &str, seller: Option<SellerId>, og: Option<&str>| {
        CreateFulfillmentInput {
            seller_id: seller,
            order_id: Some(oid.clone()),
            order_group_id: og.map(str::to_string),
            location_id: LocationId::new(),
            shipping_option_id: None,
            provider_id: prov.into(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly,
            is_return: false,
            requires_shipping: true,
            collectable_cod_minor: Paise(25_000),
            cod_advance_paid_minor: Paise(0),
            value_of_goods_minor: Paise(25_000),
            delivery_otp_required: true,
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".into(),
                postal_code: Some("560001".into()),
                city: Some("Bengaluru".into()),
                address_1: "Church St".into(),
                ..Default::default()
            },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: Some("li_a".into()),
                variant_id: None,
                inventory_item_id: None,
                title: "Shirt".into(),
                sku: "SHT-1".into(),
                barcode: None,
                hsn_code: Some("6205".into()),
                quantity: 1,
                unit_weight_grams: 400,
                length_mm: 200,
                width_mm: 150,
                height_mm: 30,
                lot_code: None,
            }],
            data: json!({}),
            metadata: json!({}),
        }
    };

    let ful_dlv = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store, &sink, &owner, make_ful("delhivery", Some(seller_a.clone()), Some("og_grp_1")), 2_000,
    )).expect("ful dlv");
    let ful_sr = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store, &sink, &owner, make_ful("shiprocket", Some(seller_b.clone()), Some("og_grp_1")), 2_010,
    )).expect("ful sr");
    let awb_dlv = ful_dlv.awb_number.clone().expect("awb dlv");
    let awb_sr = ful_sr.awb_number.clone().expect("awb sr");

    // Seller scope mismatch returns NotFound (no existence leak)
    assert!(matches!(
        FulfillmentAnomalyService::enforce_seller_scope("fulfillment", ful_dlv.id.as_str(), Some(&seller_a), Some(&seller_b)),
        Err(EngineError::NotFound { .. })
    ));

    // Missing carrier webhook secret MUST fail closed
    let uncfg_body = serde_json::to_vec(&json!({"awb_number": awb_dlv, "status_code": "PICKED_UP", "status_label": "Picked", "event_time_ms": 10_000_000})).expect("j");
    assert!(matches!(
        block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
            &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", "00", 10_000, &uncfg_body, 10_000_000,
        )),
        Err(EngineError::Unauthorized(_))
    ));

    // Register Delhivery HMAC + Shiprocket token secret
    for (prov, sec) in [("delhivery", "sec_dlv_1"), ("shiprocket", "tok_sr_secret_99")] {
        block_on(IndiaLogisticsOpsService::register_carrier_config(
            &store, &owner, &kek, &dek,
            RegisterCarrierConfigInput {
                seller_id: None, mode: CarrierMode::Byo, provider_id: prov.into(),
                partner_sub_account_id: None, raw_credentials_json: Some("{}".into()),
                raw_webhook_secret: Some(sec.into()), endpoint_url: None, priority_rank: 1, default_volumetric_divisor: 5000,
            },
            2_500,
        )).expect("cfg");
    }

    // Skew > 300s (future & past) fails closed
    let sig_dlv = compute_hmac_sha256_hex(b"sec_dlv_1", &uncfg_body).expect("sig");
    for bad_ts in [9_650_i64, 10_350_i64] {
        assert!(block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
            &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &sig_dlv, bad_ts, &uncfg_body, 10_000_000,
        )).is_err());
    }

    // Cross-carrier attack: verified delhivery webhook targeting shiprocket AWB MUST fail Forbidden
    let xprov_body = serde_json::to_vec(&json!({"awb_number": awb_sr, "status_code": "PICKED_UP", "status_label": "Spoof", "event_time_ms": 10_000_000})).expect("j");
    let xprov_sig = compute_hmac_sha256_hex(b"sec_dlv_1", &xprov_body).expect("sig");
    assert!(matches!(
        block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
            &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &xprov_sig, 10_000, &xprov_body, 10_000_000,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Shiprocket x-api-key constant-time token batch payload works; bad token fails
    let sr_body = serde_json::to_vec(&json!({
        "awb": awb_sr,
        "current_status": "IN_TRANSIT",
        "scans": [{"status_code": "PICKED_UP", "location": "Mumbai", "date_ms": 10_001_000}, {"status_code": "IN_TRANSIT", "location": "Pune", "date_ms": 10_002_000}]
    })).expect("sr");
    assert!(block_on(TrackingWebhookProcessor::ingest_carrier_webhook_with_auth(
        &store, &sink, &wh_sr, Some(&kek), Some(&dek), "shiprocket",
        WebhookAuthMode::ConstantTimeToken { token: "wrong".into(), timestamp_secs: Some(10_002) },
        &sr_body, 10_002_000,
    )).is_err());
    let sr_out = block_on(TrackingWebhookProcessor::ingest_carrier_webhook_with_auth(
        &store, &sink, &wh_sr, Some(&kek), Some(&dek), "shiprocket",
        WebhookAuthMode::ConstantTimeToken { token: "tok_sr_secret_99".into(), timestamp_secs: Some(10_002) },
        &sr_body, 10_002_000,
    )).expect("sr ok");
    assert_eq!(sr_out.normalized_status, FulfillmentStatus::InTransit);

    // Advance Delhivery to OutForDelivery; send regressive PickedUp -> quarantined (no state regression!)
    for next_st in [FulfillmentStatus::PickedUp, FulfillmentStatus::OutForDelivery] {
        block_on(FulfillmentLifecycleService::transition_fulfillment(
            &store, &sink, &owner,
            MarkFulfillmentTransitionInput {
                fulfillment_id: ful_dlv.id.clone(), next_status: next_st,
                require_full_pack_before_ship: false, pod_signature_ref: None, pod_photo_url: None, pod_lat_e7: None, pod_lng_e7: None, delivery_otp_verified: false,
            },
            10_003_000,
        )).expect("advance");
    }
    let reg_body = serde_json::to_vec(&json!({"awb_number": awb_dlv, "status_code": "PICKED_UP", "status_label": "Late Pickup", "event_time_ms": 10_004_000})).expect("j");
    let reg_sig = compute_hmac_sha256_hex(b"sec_dlv_1", &reg_body).expect("sig");
    let reg_out = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &reg_sig, 10_004, &reg_body, 10_004_000,
    )).expect("quarantine");
    assert_eq!(reg_out.normalized_status, FulfillmentStatus::OutForDelivery);
    let anomalies = block_on(FulfillmentTrackingV2Repository::list_scan_anomalies(&store, &shop, &ful_dlv.id)).expect("anom");
    assert!(anomalies.iter().any(|a| a.anomaly_kind == ScanAnomalyKind::RegressiveScan));

    // 3 NDR attempts auto-escalate to RtoInitiated
    for (idx, ms) in [(1_i64, 10_010_000_i64), (2, 10_020_000), (3, 10_030_000)] {
        if idx > 1 {
            let ofd = serde_json::to_vec(&json!({"awb_number": awb_dlv, "status_code": "OUT_FOR_DELIVERY", "status_label": "OFD", "event_time_ms": ms - 1_000})).expect("j");
            let sig = compute_hmac_sha256_hex(b"sec_dlv_1", &ofd).expect("s");
            block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
                &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &sig, ms / 1000, &ofd, ms,
            )).expect("re-ofd");
        }
        let ndr = serde_json::to_vec(&json!({"awb_number": awb_dlv, "status_code": "NDR", "status_label": "Door Locked", "event_time_ms": ms})).expect("j");
        let sig = compute_hmac_sha256_hex(b"sec_dlv_1", &ndr).expect("s");
        block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
            &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &sig, ms / 1000, &ndr, ms,
        )).expect("ndr");
    }
    let dlv_after_ndr = block_on(FulfillmentOpsRepository::find_fulfillment(&store, &shop, &ful_dlv.id)).expect("f").expect("s");
    assert_eq!(dlv_after_ndr.status, FulfillmentStatus::RtoInitiated);
    let rto_dlvd = serde_json::to_vec(&json!({"awb_number": awb_dlv, "status_code": "RTO_DELIVERED", "status_label": "RTO Done", "event_time_ms": 10_040_000})).expect("j");
    let rto_sig = compute_hmac_sha256_hex(b"sec_dlv_1", &rto_dlvd).expect("s");
    block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &rto_sig, 10_040, &rto_dlvd, 10_040_000,
    )).expect("rto dlvd");

    // Post-terminal scan on RtoDelivered quarantines PostDeliveryScan; RaceSqlStore guards concurrent OCC write!
    let post_term = serde_json::to_vec(&json!({"awb_number": awb_dlv, "status_code": "IN_TRANSIT", "status_label": "Ghost Scan", "event_time_ms": 10_050_000})).expect("j");
    let post_sig = compute_hmac_sha256_hex(b"sec_dlv_1", &post_term).expect("s");
    block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &post_sig, 10_050, &post_term, 10_050_000,
    )).expect("post term quarantine");
    let an2 = block_on(FulfillmentTrackingV2Repository::list_scan_anomalies(&store, &shop, &ful_dlv.id)).expect("an2");
    assert!(an2.iter().any(|a| a.anomaly_kind == ScanAnomalyKind::PostDeliveryScan));

    let racer = RaceSqlStore::new(SqliteTestStore::new());
    block_on(apply_migrations(&racer.inner, 1_000)).expect("m");
    let r_owner = owner_ctx(shop.clone());
    block_on(IndiaLogisticsOpsService::register_carrier_config(
        &racer.inner, &r_owner, &kek, &dek,
        RegisterCarrierConfigInput {
            seller_id: None, mode: CarrierMode::Byo, provider_id: "delhivery".into(),
            partner_sub_account_id: None, raw_credentials_json: Some("{}".into()),
            raw_webhook_secret: Some("sec_race".into()), endpoint_url: None, priority_rank: 1, default_volumetric_divisor: 5000,
        },
        2_000,
    )).expect("rcfg");
    let rf = block_on(FulfillmentLifecycleService::create_fulfillment(&racer.inner, &sink, &r_owner, make_ful("delhivery", None, None), 2_100)).expect("rf");
    racer.arm_once(SqlStmt::new(
        "UPDATE fulfillments SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&rf.id).into()],
    ));
    let rb = serde_json::to_vec(&json!({"awb_number": rf.awb_number.as_deref().expect("a"), "status_code": "PICKED_UP", "status_label": "Pick", "event_time_ms": 10_060_000})).expect("j");
    let rs = compute_hmac_sha256_hex(b"sec_race", &rb).expect("s");
    assert!(block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &racer, &sink, &wh_dlv, Some(&kek), Some(&dek), "delhivery", &rs, 10_060, &rb, 10_060_000,
    )).is_err());

    // White-label multi-seller buyer token stepper (order_group_id), expiry & revoke checks, redaction!
    let issued = block_on(TrackingLinkService::issue_tracking_link(
        &store, &owner, b"link_secret_group_view_ok!!!!!!!!",
        IssueTrackingLinkInput { order_id: oid, order_group_id: Some("og_grp_1".into()), fulfillment_id: None, caller_seller_id: None, ttl_secs: 60 },
        10_070_000,
    )).expect("link");
    let view = block_on(TrackingLinkService::get_buyer_tracking_by_token(
        &store, &buyer, b"link_secret_group_view_ok!!!!!!!!", &issued.raw_token, 10_080_000,
    )).expect("group view");
    assert_eq!(view.shipments.len(), 2);
    assert!(block_on(TrackingLinkService::get_buyer_tracking_by_token(
        &store, &buyer, b"link_secret_group_view_ok!!!!!!!!", &issued.raw_token, 10_200_000,
    )).is_err());
    block_on(TrackingLinkService::revoke_tracking_link(&store, &owner, &issued.id, 10_081_000)).expect("revoke");
    assert!(block_on(TrackingLinkService::get_buyer_tracking_by_token(
        &store, &buyer, b"link_secret_group_view_ok!!!!!!!!", &issued.raw_token, 10_082_000,
    )).is_err());

    let mut payload = json!({"lat_e7": 129715987, "rider_phone": "+919876543210", "status": "DELIVERED"});
    redact_terminal_tracking_json(&mut payload, "DELIVERED");
    assert!(payload.get("lat_e7").is_none() && payload.get("rider_phone").is_none());
}
