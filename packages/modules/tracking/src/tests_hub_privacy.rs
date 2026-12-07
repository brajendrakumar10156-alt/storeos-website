//! Real SQLite (`rusqlite`) TDD integration tests for `storeos-tracking` Task 7:
//! Zero-KV DO/WS/SSE Hub, 64-frame catch-up/resync, D1 coalescer, GPS rate limit & anti-spoof,
//! dark-store/drop geofences, LZ4/CRC32/XxHash64 trail archiver + bomb guard,
//! masked phone relay (incl. token-gated buyer call), and terminal privacy redaction.
#![allow(clippy::expect_used)]

use crate::geo_e7::CoordE7;
use crate::hub_coalescer::CoalescerState;
use crate::hub_controller::{
    format_sse_frame, format_sse_heartbeat, HubSubscriberRole, LiveHubController, ReplayResult,
    SseChunkDecoder,
};
use crate::migrations::apply_migrations;
use crate::models_fleet::{DeliveryTaskKind, DeliveryTaskStatus, StopKind, VehicleType};
use crate::models_telemetry::{
    AssignTaskInput, CoalescedHubPing, CreateDeliveryTaskInput, CreateRiderInput, CreateStopInput,
    CreateVehicleInput, PingStatus, StartShiftInput, TrackPingInput,
};
use crate::phone_relay::{MemoryTelephonyBridge, PhoneRelayService, UpsertTelephonyConfigInput};
use crate::privacy_redactor::redact_terminal_task_privacy;
use crate::service_dispatch::DispatchService;
use crate::service_fleet::FleetService;
use crate::service_telemetry::{LiveTelemetrySession, TelemetryService};
use crate::test_sqlite::{owner_ctx, rider_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use crate::trail_archiver::{
    decompress_and_verify_trail, MemoryObjectArchiveStore, TrailArchiver, MAX_DECOMPRESSED_TRAIL_BYTES,
};
use futures::executor::block_on;
use serde_json::json;
use storeos_fulfillment::migrations::apply_migrations as apply_fulfillment_migrations;
use storeos_fulfillment::models::{CarrierMode, FulfillmentAddressDto, FulfillmentWorkflowMode};
use storeos_fulfillment::models_inputs::{
    CreateFulfillmentInput, CreateFulfillmentItemInput, RegisterCarrierConfigInput,
};
use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
use storeos_fulfillment::service_india_ops::IndiaLogisticsOpsService;
use storeos_fulfillment::tracking_links::{IssueTrackingLinkInput, TrackingLinkService};
use storeos_kernel::events::DomainEvent;
use storeos_kernel::locking::MemoryLockStore;
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{CustomerId, EngineError, OrderId, Paise, SecretString, ShopId, UserId};
use storeos_stock_location::geo_ops::{
    set_location_geofence, GeofenceRuleInput, GeofenceZoneKind, SetLocationGeofenceInput,
};
use storeos_stock_location::migrations::apply_migrations as apply_stock_migrations;
use storeos_stock_location::models::{CreateStockLocationInput, LocationKind};
use storeos_stock_location::service::StockLocationService;

#[test]
fn task7_hub_sse_coalescer_lz4_phone_relay_and_privacy_redaction_work() {
    let store = SqliteTestStore::new();
    block_on(apply_stock_migrations(&store, 1_000)).expect("stock mig");
    block_on(apply_fulfillment_migrations(&store, 1_000)).expect("ful mig");
    block_on(apply_migrations(&store, 1_000)).expect("tracking mig");

    let sink = RecordingEventSink::default();
    let locks = MemoryLockStore::new();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let now = 1_700_100_000_000_i64;
    let sealing_key = SecretString::new("0123456789abcdef0123456789abcdef");

    let pickup = CoordE7::new(129_756_000, 776_066_000).expect("pickup");
    let mid = CoordE7::new(129_765_000, 776_150_000).expect("mid");
    let approach = CoordE7::new(129_779_000, 776_380_000).expect("approach");
    let drop_pt = CoordE7::new(129_780_000, 776_400_000).expect("drop");

    let loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Koramangala Dark Store".into(),
            location_kind: Some(LocationKind::DarkStore),
            ..Default::default()
        },
        now,
    ))
    .expect("dark store");

    block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &loc.id,
        SetLocationGeofenceInput {
            coord: Some(pickup),
            geofence_radius_m: Some(250),
            geofence_polygon: None,
            address_coord: None,
            expected_version: Some(loc.version),
            replace_zones: true,
            zones: vec![GeofenceRuleInput {
                name: "DarkStore Perimeter".into(),
                zone_kind: GeofenceZoneKind::Radius,
                radius_m: Some(250),
                polygon: vec![],
                priority_rank: Some(1),
                is_active: Some(true),
            }],
        },
        now + 10,
    ))
    .expect("geofence");

    let dek = generate_sealed_tenant_dek(&sealing_key, &shop).expect("dek");
    block_on(IndiaLogisticsOpsService::register_carrier_config(
        &store,
        &owner,
        &sealing_key,
        &dek,
        RegisterCarrierConfigInput {
            seller_id: None,
            mode: CarrierMode::Byo,
            provider_id: "delhivery".into(),
            partner_sub_account_id: None,
            raw_credentials_json: Some("{}".into()),
            raw_webhook_secret: Some("wh_tracking_test_secret".into()),
            endpoint_url: None,
            priority_rank: 1,
            default_volumetric_divisor: 5000,
        },
        now + 15,
    ))
    .expect("carrier cfg");

    let order_id = OrderId::new();
    let ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &owner,
        CreateFulfillmentInput {
            seller_id: None,
            order_id: Some(order_id.clone()),
            order_group_id: None,
            location_id: loc.id.clone(),
            shipping_option_id: None,
            provider_id: "delhivery".into(),
            workflow_mode: FulfillmentWorkflowMode::OneStepShipOnly,
            is_return: false,
            requires_shipping: true,
            collectable_cod_minor: Paise(0),
            cod_advance_paid_minor: Paise(0),
            value_of_goods_minor: Paise(50_000),
            delivery_otp_required: false,
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".into(),
                postal_code: Some("560034".into()),
                city: Some("Bengaluru".into()),
                address_1: "HSR Sector 2".into(),
                ..Default::default()
            },
            items: vec![CreateFulfillmentItemInput {
                line_item_id: Some("li_1".into()),
                variant_id: None,
                inventory_item_id: None,
                title: "Grocery Pack".into(),
                sku: "GRC-1".into(),
                barcode: None,
                hsn_code: None,
                quantity: 1,
                unit_weight_grams: 1_500,
                length_mm: 200,
                width_mm: 150,
                height_mm: 100,
                lot_code: None,
            }],
            data: json!({}),
            metadata: json!({}),
        },
        now + 20,
    ))
    .expect("fulfillment");

    let link_secret = b"storeos-tracking-hmac-secret-32b";
    let issued_link = block_on(TrackingLinkService::issue_tracking_link(
        &store,
        &owner,
        link_secret,
        IssueTrackingLinkInput {
            order_id: order_id.clone(),
            order_group_id: None,
            fulfillment_id: Some(ful.id.clone()),
            caller_seller_id: None,
            ttl_secs: 3600,
        },
        now + 30,
    ))
    .expect("tracking link");

    let rider = block_on(FleetService::create_rider(
        &store,
        &sink,
        &owner,
        Some(&sealing_key),
        CreateRiderInput {
            user_id: UserId::new(),
            seller_id: None,
            display_name: "Kiran Rao".into(),
            phone_raw: "+919876501234".into(),
            license_no: Some("KA03-9901".into()),
            license_expiry_ms: Some(now + 86_400_000),
        },
        now + 40,
    ))
    .expect("rider");
    let veh = block_on(FleetService::create_vehicle(
        &store,
        &owner,
        CreateVehicleInput {
            registration_no: "KA03EV7788".into(),
            vehicle_type: VehicleType::EvScooter,
            max_payload_grams: 15_000,
            max_volume_cm3: 50_000,
            current_odometer_meters: 100,
        },
        now + 50,
    ))
    .expect("veh");
    let rider_actor = rider_ctx(shop.clone(), rider.id.clone());
    block_on(FleetService::start_shift(
        &store,
        &rider_actor,
        StartShiftInput {
            rider_id: rider.id.clone(),
            vehicle_id: Some(veh.id.clone()),
            stock_location_id: loc.id.clone(),
            start_coord: Some(pickup),
        },
        now + 60,
    ))
    .expect("shift");

    let task = block_on(DispatchService::create_delivery_task(
        &store,
        &sink,
        &owner,
        CreateDeliveryTaskInput {
            seller_id: None,
            fulfillment_id: ful.id.clone(),
            order_id: Some(order_id),
            order_group_id: None,
            stock_location_id: Some(loc.id),
            task_kind: DeliveryTaskKind::ForwardDelivery,
            pickup_coord: pickup,
            drop_coord: drop_pt,
            drop_pin: Some("560034".into()),
            promised_arrival_ms: Some(now + 600_000),
            weight_grams: 1_500,
            collectable_cod_minor: Paise(0),
            otp_raw: None,
            stops: vec![CreateStopInput {
                stop_kind: StopKind::Drop,
                coord: drop_pt,
                radius_m: 120,
                address_summary: "HSR Sector 2".into(),
                customer_masked_phone: Some("+919911223344".into()),
                locked: false,
            }],
        },
        now + 70,
    ))
    .expect("task");

    block_on(DispatchService::assign_task(
        &store,
        &locks,
        &sink,
        &owner,
        AssignTaskInput {
            task_id: task.id.clone(),
            rider_id: rider.id.clone(),
            vehicle_id: Some(veh.id),
        },
        now + 80,
    ))
    .expect("assign");
    block_on(DispatchService::transition_task_status(
        &store,
        &sink,
        &rider_actor,
        &task.id,
        DeliveryTaskStatus::PickedUp,
        None,
        now + 90,
    ))
    .expect("picked up");

    // 1. Live Hub SSE 64-frame ring buffer + spoof rejection + geofence dedup
    let mut hub = LiveHubController::new(task.id.clone(), shop.clone());
    hub.register_subscriber("sub-buyer-1".into(), HubSubscriberRole::Buyer, now + 90);
    assert_eq!(format_sse_heartbeat(), ": heartbeat\n\n");
    let mut coalescer = CoalescerState::default();

    let spoof = block_on(TelemetryService::ingest_gps_ping(
        &store,
        &locks,
        &sink,
        LiveTelemetrySession { hub: Some(&mut hub), coalescer: &mut coalescer },
        &rider_actor,
        &task.id,
        TrackPingInput {
            coord: pickup,
            speed_cms: 800,
            heading_deg: 90,
            accuracy_m: 10,
            battery_pct: 95,
            is_mock_location: true,
            seq_no: 1,
            recorded_at_ms: now + 10_000,
        },
    ))
    .expect("spoof");
    assert_eq!(spoof.status, PingStatus::Spoofed);
    assert_eq!(hub.buffered_len(), 0);

    for (seq, (pt, ts_off)) in [
        (pickup, 20_000_i64),
        (mid, 140_000_i64),
        (approach, 320_000_i64),
        (drop_pt, 350_000_i64),
    ]
    .into_iter()
    .enumerate()
    {
        let out = block_on(TelemetryService::ingest_gps_ping(
            &store,
            &locks,
            &sink,
            LiveTelemetrySession { hub: Some(&mut hub), coalescer: &mut coalescer },
            &rider_actor,
            &task.id,
            TrackPingInput {
                coord: pt,
                speed_cms: 900,
                heading_deg: 75,
                accuracy_m: 10,
                battery_pct: 90,
                is_mock_location: false,
                seq_no: i64::try_from(seq + 2).unwrap_or(2),
                recorded_at_ms: now + ts_off,
            },
        ))
        .expect("valid ping");
        assert_eq!(out.status, PingStatus::Accepted);
    }
    assert!(hub.buffered_len() >= 4);
    assert!(sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::GeofenceTriggered { trigger_kind, .. } if trigger_kind == "ENTER_DROP"
    )));

    for i in 0..70_i64 {
        hub.publish_ping(
            &CoalescedHubPing {
                coord: drop_pt,
                speed_cms: 500,
                heading_deg: 0,
                eta_secs: 30,
                recorded_at_ms: now + 400_000 + i * 1_000,
                seq_no: u64::try_from(100 + i).unwrap_or(100),
            },
            &rider.id,
            &task.id,
            &ful.id,
        )
        .expect("publish");
    }
    assert_eq!(hub.buffered_len(), 64);
    assert!(matches!(hub.replay_since(Some(1)), ReplayResult::ResyncRequired { .. }));

    let recent = match hub.replay_since(Some(72)) {
        ReplayResult::Ok(v) => v,
        ReplayResult::ResyncRequired { .. } => Vec::new(),
    };
    let wire = recent.first().map(format_sse_frame).expect("frame");
    let split = wire.len() / 2;
    let mut decoder = SseChunkDecoder::default();
    assert!(decoder.push_chunk(wire.get(..split).expect("p1").as_bytes()).expect("c1").is_empty());
    assert_eq!(decoder.push_chunk(wire.get(split..).expect("p2").as_bytes()).expect("c2").len(), 1);

    // 2. LZ4 Trail Archiver + CRC32 + XxHash64 + Decompression bomb guard
    let archive_store = MemoryObjectArchiveStore::default();
    let archive = block_on(TrailArchiver::archive_task_trail(
        &store, &archive_store, &owner, &task.id, now + 500_000, 90,
    ))
    .expect("archive trail");
    assert!(archive.b2_object_key.contains(&format!("shops/{shop}/trails/{}", task.id)));
    assert!(archive.point_count >= 4);
    let raw_lz4 = archive_store.objects.borrow().get(&archive.b2_object_key).cloned().expect("lz4");
    let verified = decompress_and_verify_trail(&raw_lz4, archive.crc32_checksum, &archive.xxhash64_hex)
        .expect("verify trail");
    assert_eq!(verified.len(), usize::try_from(archive.point_count).unwrap_or(0));

    let mut bomb = u32::try_from(MAX_DECOMPRESSED_TRAIL_BYTES + 4096)
        .expect("bomb u32")
        .to_le_bytes()
        .to_vec();
    bomb.extend_from_slice(&[0_u8; 16]);
    assert!(matches!(
        decompress_and_verify_trail(&bomb, archive.crc32_checksum, &archive.xxhash64_hex),
        Err(EngineError::Validation { code: "TRAIL_DECOMPRESSION_LIMIT", .. })
    ));

    // 3. Masked telephony relay + buyer token call + terminal privacy scrub
    let bridge = MemoryTelephonyBridge::default();
    block_on(PhoneRelayService::upsert_telephony_config(
        &store,
        &owner,
        &sealing_key,
        UpsertTelephonyConfigInput {
            provider_slug: "exotel".into(),
            virtual_did_number: "+918040009999".into(),
            webhook_secret: "exotel-wh-secret-2026".into(),
            endpoint_url: Some("https://api.exotel.in/v1/calls".into()),
        },
        now + 510_000,
    ))
    .expect("telephony cfg");

    let rider_call = block_on(PhoneRelayService::initiate_masked_call_rider(
        &store, &locks, &bridge, &rider_actor, &task.id, "+919911223344", now + 520_000,
    ))
    .expect("rider masked call");
    assert_eq!(rider_call.callee_masked_display, "+91-XXXXXX3344");
    assert_eq!(rider_call.proxy_number_masked, "+91-XXXXXX9999");

    let buyer_actor = storefront_ctx(shop, Some(CustomerId::new()));
    let buyer_call = block_on(PhoneRelayService::initiate_masked_call_by_token(
        &store, &locks, &bridge, &buyer_actor, link_secret, &issued_link.raw_token, now + 530_000,
    ))
    .expect("buyer token call");
    assert_eq!(buyer_call.callee_masked_display, "+91-XXXXXX1234");

    block_on(DispatchService::transition_task_status(
        &store, &sink, &rider_actor, &task.id, DeliveryTaskStatus::Delivered, None, now + 595_000,
    ))
    .expect("deliver");
    block_on(redact_terminal_task_privacy(
        &store, &owner, Some(&mut hub), &task.id, "DELIVERED", now + 600_000,
    ))
    .expect("redact terminal");
    assert!(hub.is_closed());
    let after = block_on(DispatchService::get_task(&store, &owner, &task.id)).expect("get").expect("exists");
    assert!(after.last_lat_e7.is_none());
    assert!(after.last_lng_e7.is_none());
    assert!(block_on(PhoneRelayService::initiate_masked_call_rider(
        &store, &locks, &bridge, &rider_actor, &task.id, "+919911223344", now + 610_000,
    )).is_err());
}
