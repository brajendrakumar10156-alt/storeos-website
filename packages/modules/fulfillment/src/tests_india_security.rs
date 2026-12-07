//! Real-SQLite tests: Tenant DEK creds, SSRF, Webhook HMAC+Replay+Dedup, NDR, CRF UTR, EWB, PDF & XLSX.
#![allow(clippy::expect_used)]

use crate::engine_cod_rto::{assess_rto_risk, calculate_advance_cod_split};
use crate::exports::FulfillmentExports;
use crate::migrations::apply_migrations;
use crate::models::{
    CarrierMode, EwayTransportMode, EwayVehicleType, FulfillmentAddressDto, FulfillmentWorkflowMode,
    NdrBuyerAction,
};
use crate::models_inputs::{
    CreateFulfillmentInput, CreateFulfillmentItemInput, MarkFulfillmentTransitionInput,
    ReconcileCodRemittanceInput, RegisterCarrierConfigInput, ResolveNdrBuyerInput,
};
use crate::models_logistics::{
    AdvanceCodKind, AdvanceCodPolicy, DispatchLabelInput, EwayBillPrecheckInput, RtoSignals,
};
use crate::provider_traits::CarrierSecurityCoordinator;
use crate::repository::FulfillmentCatalogRepository;
use crate::repository_ops::FulfillmentOpsRepository;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::test_sqlite::{
    owner_ctx, storefront_ctx, webhook_ctx, RecordingEventSink, SqliteTestStore,
};
use crate::tracking_links::{IssueTrackingLinkInput, TrackingLinkService};
use crate::validators::evaluate_eway_precheck;
use crate::webhooks::TrackingWebhookProcessor;
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{CustomerId, LocationId, OrderId, Paise, SecretString, ShopId};

#[test]
fn india_rto_advance_cod_eway_precheck_and_exports_enforce_safety() {
    let rto = assess_rto_risk(&RtoSignals {
        global_rto_hash_hit: true,
        high_risk_pincode: true,
        vague_landmark: true,
        order_total_minor: Paise(600_000),
        night_order_hour: false,
        prior_buyer_cancel_count: 0,
    });
    assert!(rto.score >= 85 && rto.hide_cod && rto.require_cod_otp);

    let split = calculate_advance_cod_split(
        &AdvanceCodPolicy {
            kind: AdvanceCodKind::PercentageOfOrder { advance_bps: 2_500 },
            gateway_fee_bps: 200,
        },
        Paise(100_000),
    )
    .expect("advance cod split");
    assert_eq!(split.prepaid_now, Paise(25_000));
    assert_eq!(split.collectable_cod, Paise(75_000));
    assert_eq!(split.estimated_gateway_fee, Paise(500));

    let ewb_road = evaluate_eway_precheck(&EwayBillPrecheckInput {
        value_of_goods_minor: Paise(5_500_000),
        threshold_minor: Paise(5_000_000),
        all_services: false,
        zero_gst_mode: false,
        dispatch_pincode: "560001".into(),
        delivery_pincode: "400001".into(),
        distance_km: 980,
        transport_mode: EwayTransportMode::Road,
        vehicle_type: Some(EwayVehicleType::Regular),
        vehicle_no: Some("KA01AB1234".into()),
        transporter_id: Some("29AABCT1332L000".into()),
        trans_doc_no: None,
        is_challan_stock_transfer: false,
    })
    .expect("ewb road");
    assert!(ewb_road.required && ewb_road.part_b_ready);

    // Same PIN with 0km fails NIC validation
    let same_pin_zero = evaluate_eway_precheck(&EwayBillPrecheckInput {
        value_of_goods_minor: Paise(5_500_000),
        threshold_minor: Paise(5_000_000),
        all_services: false,
        zero_gst_mode: false,
        dispatch_pincode: "560001".into(),
        delivery_pincode: "560001".into(),
        distance_km: 0,
        transport_mode: EwayTransportMode::Road,
        vehicle_type: None,
        vehicle_no: None,
        transporter_id: None,
        trans_doc_no: None,
        is_challan_stock_transfer: false,
    });
    assert!(same_pin_zero.is_err());

    let ctx = owner_ctx(ShopId::new());
    let pdf = FulfillmentExports::render_a4_dispatch_label_pdf(
        &ctx,
        "Jaipur Weaves",
        &DispatchLabelInput {
            order_display_id: "ORD-101".into(),
            carrier_name: "Delhivery".into(),
            awb_number: "DLV77665544".into(),
            zone: "METRO".into(),
            weight_grams: 450,
            chargeable_grams: 500,
            collectable_cod_minor: Paise(199_900),
            buyer_name: "Asha Sharma".into(),
            shipping_line: "Bapu Nagar, Jaipur".into(),
            destination_pincode: "302015".into(),
            box_index: 1,
            total_boxes: 2,
            ewb_number: Some("EWB88776655".into()),
        },
    )
    .expect("pdf");
    assert!(pdf.starts_with(b"%PDF-1."));
}

#[test]
fn dek_encryption_ssrf_webhook_dedup_ndr_and_cod_crf_work_end_to_end() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    block_on(apply_migrations(&store, 1_000)).expect("migrate");

    let shop = ShopId::new();
    let other_shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let wh_ctx = webhook_ctx(shop.clone(), "delhivery");
    let master_kek = SecretString::new("0123456789abcdef0123456789abcdef");
    let shop_dek = generate_sealed_tenant_dek(&master_kek, &shop).expect("dek");
    let other_dek = generate_sealed_tenant_dek(&master_kek, &other_shop).expect("other dek");

    // SSRF custom:* check blocks metadata IP
    let ssrf_err = block_on(IndiaLogisticsOpsService::register_carrier_config(
        &store,
        &owner,
        &master_kek,
        &shop_dek,
        RegisterCarrierConfigInput {
            seller_id: None,
            mode: CarrierMode::Byo,
            provider_id: "custom:shadow".into(),
            partner_sub_account_id: None,
            raw_credentials_json: Some("{\"token\":\"sec\"}".into()),
            raw_webhook_secret: Some("whsec_abc".into()),
            endpoint_url: Some("http://169.254.169.254/latest/meta-data".into()),
            priority_rank: 10,
            default_volumetric_divisor: 5_000,
        },
        1_200,
    ));
    assert!(ssrf_err.is_err());

    // Seal real BYO Delhivery credentials + webhook secret
    let cfg = block_on(IndiaLogisticsOpsService::register_carrier_config(
        &store,
        &owner,
        &master_kek,
        &shop_dek,
        RegisterCarrierConfigInput {
            seller_id: None,
            mode: CarrierMode::Byo,
            provider_id: "delhivery".into(),
            partner_sub_account_id: Some("SUB-DEL-01".into()),
            raw_credentials_json: Some("{\"api_token\":\"tok_live_123\"}".into()),
            raw_webhook_secret: Some("whsec_delhivery_2026".into()),
            endpoint_url: Some("https://track.delhivery.com/api".into()),
            priority_rank: 1,
            default_volumetric_divisor: 5_000,
        },
        1_300,
    ))
    .expect("register carrier");
    assert!(cfg.has_credentials && cfg.has_webhook_secret);

    // Cross-shop DEK CANNOT unseal Shop A's carrier secrets!
    let (_cid, cred_opt, _) = block_on(FulfillmentCatalogRepository::find_sealed_carrier_secrets(
        &store, &shop, "delhivery",
    ))
    .expect("find sealed")
    .expect("present");
    let unseal_cross = CarrierSecurityCoordinator::unseal_carrier_secret(
        &master_kek,
        &other_dek,
        &other_shop,
        &cfg.id,
        "creds",
        cred_opt.as_deref().expect("sealed"),
    );
    assert!(unseal_cross.is_err(), "cross-tenant DEK unseal must fail");

    // Circuit breaker trips after 3 consecutive failures
    let coord = CarrierSecurityCoordinator::new();
    for _ in 0..3 {
        coord.record_outcome(&shop, "delhivery", false, 5_000);
    }
    assert!(coord.check_breaker(&shop, "delhivery", 5_005).is_err());

    // Create COD fulfillment + dispatch
    let loc = LocationId::new();
    let order_id = OrderId::new();
    let ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &owner,
        CreateFulfillmentInput {
            seller_id: None,
            order_id: Some(order_id.clone()),
            order_group_id: None,
            location_id: loc,
            shipping_option_id: None,
            provider_id: "delhivery".into(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly,
            is_return: false,
            requires_shipping: true,
            collectable_cod_minor: Paise(120_000),
            cod_advance_paid_minor: Paise(0),
            value_of_goods_minor: Paise(120_000),
            delivery_otp_required: true,
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".into(),
                postal_code: Some("560001".into()),
                address_1: "Indiranagar".into(),
                ..Default::default()
            },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: None,
                variant_id: None,
                inventory_item_id: None,
                title: "Saree".into(),
                sku: "SAR-1".into(),
                barcode: None,
                hsn_code: Some("500710".into()),
                quantity: 1,
                unit_weight_grams: 450,
                length_mm: 200,
                width_mm: 150,
                height_mm: 50,
                lot_code: None,
            }],
            data: json!({}),
            metadata: json!({}),
        },
        2_000,
    ))
    .expect("create cod ful");
    let awb = ful.awb_number.clone().expect("awb");

    for next_st in [
        crate::models::FulfillmentStatus::PickedUp,
        crate::models::FulfillmentStatus::OutForDelivery,
    ] {
        let m = MarkFulfillmentTransitionInput {
            fulfillment_id: ful.id.clone(),
            next_status: next_st,
            require_full_pack_before_ship: false,
            pod_signature_ref: None,
            pod_photo_url: None,
            pod_lat_e7: None,
            pod_lng_e7: None,
            delivery_otp_verified: false,
        };
        block_on(FulfillmentLifecycleService::transition_fulfillment(&store, &sink, &owner, m, 3_000)).expect("advance");
    }

    // Forged signature MUST fail closed
    let ndr_body = serde_json::to_vec(&json!({
        "awb_number": awb,
        "status_code": "NDR",
        "status_label": "Consignee Not Available",
        "location_city": "Bengaluru",
        "remarks": "Door locked",
        "event_time_ms": 10_000_000
    }))
    .expect("body");
    let forged = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store,
        &sink,
        &wh_ctx,
        Some(&master_kek),
        Some(&shop_dek),
        "delhivery",
        "0000000000000000",
        10_000,
        &ndr_body,
        10_000_000,
    ));
    assert!(forged.is_err());

    // Valid HMAC succeeds + duplicate delivery is idempotent!
    let sig = compute_hmac_sha256_hex(b"whsec_delhivery_2026", &ndr_body).expect("sig");
    let out1 = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store,
        &sink,
        &wh_ctx,
        Some(&master_kek),
        Some(&shop_dek),
        "delhivery",
        &sig,
        10_000,
        &ndr_body,
        10_000_000,
    ))
    .expect("wh 1");
    assert!(!out1.deduped_noop && out1.ndr_created);

    let out2 = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &store,
        &sink,
        &wh_ctx,
        Some(&master_kek),
        Some(&shop_dek),
        "delhivery",
        &sig,
        10_000,
        &ndr_body,
        10_005_000,
    ))
    .expect("wh dup");
    assert!(out2.deduped_noop);

    // Authenticated customer resolves NDR with new address before RTO
    let ndr_row = block_on(store.query_one_opt(
        "SELECT id FROM ndr_events WHERE shop_id = ? LIMIT 1",
        vec![shop.as_str().into()],
    ))
    .expect("ndr q")
    .expect("ndr exists");
    let nid = storeos_mod_common::row_typed_id(&ndr_row, "id").expect("nid");
    let res_ndr = block_on(IndiaLogisticsOpsService::resolve_ndr_buyer_action(
        &store,
        &buyer,
        ResolveNdrBuyerInput {
            ndr_id: nid,
            action: NdrBuyerAction::UpdateAddressAndPhone,
            updated_phone: Some("+919876543210".into()),
            updated_address: Some(FulfillmentAddressDto {
                country_code: "IN".into(),
                postal_code: Some("560038".into()),
                address_1: "12th Main Indiranagar".into(),
                ..Default::default()
            }),
            reschedule_date: Some("2026-12-07".into()),
        },
        10_010_000,
    ))
    .expect("buyer resolve ndr");
    assert_eq!(res_ndr.ndr_status, "ACTIONED");

    // Re-attempt OutForDelivery -> Delivered webhook -> Reconcile CRF + Signed tracking link!
    for (st, lbl, otp, ts, ms) in [
        ("OUT_FOR_DELIVERY", "Out For Delivery", false, 10_030_i64, 10_030_000_i64),
        ("DELIVERED", "Delivered with OTP", true, 10_050_i64, 10_050_000_i64),
    ] {
        let body = serde_json::to_vec(&json!({
            "awb_number": ful.awb_number.as_deref().expect("awb"),
            "status_code": st, "status_label": lbl,
            "delivery_otp_verified": otp, "qc_passed": otp, "event_time_ms": ms
        })).expect("body");
        let sig = compute_hmac_sha256_hex(b"whsec_delhivery_2026", &body).expect("sig");
        block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
            &store, &sink, &wh_ctx, Some(&master_kek), Some(&shop_dek), "delhivery", &sig, ts, &body, ms,
        )).expect("webhook");
    }
    assert!(matches!(
        block_on(TrackingWebhookProcessor::get_public_tracking_timeline(
            &store, &buyer, ful.awb_number.as_deref().expect("awb"),
        )),
        Err(storeos_kernel::types::EngineError::Forbidden { .. })
    ));
    let guest = storefront_ctx(shop.clone(), None);
    assert!(matches!(
        block_on(TrackingWebhookProcessor::get_public_tracking_timeline(
            &store, &guest, ful.awb_number.as_deref().expect("awb"),
        )),
        Err(storeos_kernel::types::EngineError::Forbidden { .. })
    ));
    let link = block_on(TrackingLinkService::issue_tracking_link(
        &store, &owner, b"link_signing_secret_32_bytes_ok!!",
        IssueTrackingLinkInput {
            order_id, order_group_id: None, fulfillment_id: Some(ful.id.clone()),
            caller_seller_id: None, ttl_secs: 3_600,
        },
        10_055_000,
    )).expect("issue link");
    let buyer_view = block_on(TrackingLinkService::get_buyer_tracking_by_token(
        &store, &buyer, b"link_signing_secret_32_bytes_ok!!", &link.raw_token, 10_056_000,
    )).expect("buyer token view");
    assert!(buyer_view.shipments.first().expect("ship").is_delivered);
    let guest_view = block_on(TrackingLinkService::get_buyer_tracking_by_token(
        &store, &guest, b"link_signing_secret_32_bytes_ok!!", &link.raw_token, 10_056_500,
    )).expect("guest token view");
    assert!(guest_view.shipments.first().expect("ship").is_delivered);

    let timeline = block_on(TrackingWebhookProcessor::get_public_tracking_timeline(
        &store, &owner, ful.awb_number.as_deref().expect("awb"),
    )).expect("admin timeline");
    assert!(timeline.is_delivered);
    let sse = TrackingWebhookProcessor::render_sse_tracking_frame(&timeline).expect("sse");
    assert!(sse.starts_with("id: ") && sse.contains("event: tracking_update"));

    let crf = block_on(IndiaLogisticsOpsService::reconcile_cod_remittance(
        &store,
        &sink,
        &owner,
        ReconcileCodRemittanceInput {
            provider_id: "delhivery".into(),
            crf_id: "=CMD|' /C calc'!A0".into(),
            bank_utr: "HDFC000998877".into(),
            remitted_at_ms: 10_090_000,
            fulfillment_ids: vec![ful.id.clone()],
            gross_cod_minor: Paise(120_000),
            freight_deducted_minor: Paise(5_000),
            cod_fee_deducted_minor: Paise(2_000),
            rto_charge_deducted_minor: Paise(0),
            net_remitted_minor: Paise(113_000),
        },
        10_090_000,
    ))
    .expect("crf batch");

    let ful_updated =
        block_on(FulfillmentOpsRepository::find_fulfillment(&store, &shop, &ful.id))
            .expect("find")
            .expect("some");
    let xlsx = FulfillmentExports::export_cod_remittance_xlsx(&owner, &crf, &[ful_updated])
        .expect("xlsx export");
    assert!(xlsx.starts_with(b"PK"));
}
