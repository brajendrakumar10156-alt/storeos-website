//! Real SQLite (`rusqlite`) TDD tests for `storeos-tracking` Task 6 (Part 2):
//! lock-partitioned stop optimization, stop skip, Open-Box OTP POD completion,
//! terminal GPS redaction & COD->UPI swap sync.
#![allow(clippy::expect_used)]

use crate::geo_e7::CoordE7;
use crate::migrations::apply_migrations;
use crate::models_fleet::{
    CodSettlementMode, DeliveryTaskKind, DeliveryTaskStatus, RiderShiftStatus, StopKind,
    StopStatus, VehicleType,
};
use crate::models_telemetry::{
    AssignTaskInput, CompleteTaskPodInput, CreateDeliveryTaskInput, CreateRiderInput,
    CreateStopInput, CreateVehicleInput, StartShiftInput,
};
use crate::service_dispatch::DispatchService;
use crate::service_fleet::FleetService;
use crate::test_sqlite::{owner_ctx, rider_ctx, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::locking::MemoryLockStore;
use storeos_kernel::types::{
    EngineError, FulfillmentId, LocationId, OrderId, Paise, ShopId, UserId,
};

#[test]
fn task6_stop_optimize_skip_open_box_pod_and_cod_swap_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("migrations");
    let sink = RecordingEventSink::default();
    let locks = MemoryLockStore::new();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let now = 1_700_000_000_000_i64;

    let rider = block_on(FleetService::create_rider(
        &store,
        &sink,
        &owner,
        None,
        CreateRiderInput {
            user_id: UserId::new(),
            seller_id: None,
            display_name: "Vikram Singh".into(),
            phone_raw: "+919876543211".into(),
            license_no: Some("KA05-2026-1122".into()),
            license_expiry_ms: Some(now + 86_400_000),
        },
        now,
    ))
    .expect("rider");
    let vehicle = block_on(FleetService::create_vehicle(
        &store,
        &owner,
        CreateVehicleInput {
            registration_no: "KA05EV5501".into(),
            vehicle_type: VehicleType::Bike,
            max_payload_grams: 12_000,
            max_volume_cm3: 45_000,
            current_odometer_meters: 500,
        },
        now,
    ))
    .expect("vehicle");

    let dark_loc = LocationId::new();
    let pickup = CoordE7::new(129_756_000, 776_066_000).expect("pickup");
    let drop_far = CoordE7::new(129_840_000, 776_700_000).expect("drop far");
    let drop_near = CoordE7::new(129_760_000, 776_100_000).expect("drop near");
    let rider_actor = rider_ctx(shop.clone(), rider.id.clone());

    let shift = block_on(FleetService::start_shift(
        &store,
        &rider_actor,
        StartShiftInput {
            rider_id: rider.id.clone(),
            vehicle_id: Some(vehicle.id.clone()),
            stock_location_id: dark_loc.clone(),
            start_coord: Some(pickup),
        },
        now + 100,
    ))
    .expect("shift");

    let task = block_on(DispatchService::create_delivery_task(
        &store,
        &sink,
        &owner,
        CreateDeliveryTaskInput {
            seller_id: None,
            fulfillment_id: FulfillmentId::new(),
            order_id: Some(OrderId::new()),
            order_group_id: None,
            stock_location_id: Some(dark_loc),
            task_kind: DeliveryTaskKind::ForwardDelivery,
            pickup_coord: pickup,
            drop_coord: drop_near,
            drop_pin: Some("560038".into()),
            promised_arrival_ms: Some(now + 1_800_000),
            weight_grams: 2_500,
            collectable_cod_minor: Paise(49_900),
            otp_raw: Some("4829".into()),
            stops: vec![
                CreateStopInput {
                    stop_kind: StopKind::Pickup,
                    coord: pickup,
                    radius_m: 120,
                    address_summary: "Indiranagar Dark Store".into(),
                    customer_masked_phone: None,
                    locked: true,
                },
                CreateStopInput {
                    stop_kind: StopKind::Drop,
                    coord: drop_far,
                    radius_m: 100,
                    address_summary: "Stop Far Damaged Check".into(),
                    customer_masked_phone: Some("+919988776655".into()),
                    locked: false,
                },
                CreateStopInput {
                    stop_kind: StopKind::Drop,
                    coord: drop_near,
                    radius_m: 100,
                    address_summary: "Buyer Near Home".into(),
                    customer_masked_phone: Some("+91-XXXXXX3210".into()),
                    locked: false,
                },
            ],
        },
        now + 200,
    ))
    .expect("task");

    // OTP hashed, never plaintext
    let otp_res = block_on(store.query_all(
        "SELECT otp_digest_hex FROM delivery_tasks WHERE id = ?",
        vec![task.id.as_str().into()],
    ))
    .expect("otp query");
    let digest = otp_res
        .rows
        .first()
        .and_then(|r| r.get("otp_digest_hex"))
        .and_then(serde_json::Value::as_str)
        .expect("digest");
    assert_ne!(digest, "4829");
    assert_eq!(digest.len(), 64);

    block_on(DispatchService::assign_task(
        &store,
        &locks,
        &sink,
        &owner,
        AssignTaskInput {
            task_id: task.id.clone(),
            rider_id: rider.id.clone(),
            vehicle_id: Some(vehicle.id.clone()),
        },
        now + 300,
    ))
    .expect("assign");

    // Locked pickup stays seq 1, near drop moves ahead of far drop, far stop skipped
    let reordered = block_on(DispatchService::reorder_stops_for_task(
        &store,
        &rider_actor,
        &task.id,
        pickup,
        now + 400,
    ))
    .expect("reorder");
    assert_eq!(reordered.first().expect("s1").stop_kind, StopKind::Pickup);
    assert_eq!(reordered.get(1).expect("s2").address_summary, "Buyer Near Home");
    let skipped = block_on(DispatchService::skip_stop(
        &store,
        &rider_actor,
        &task.id,
        &reordered.get(2).expect("far").id,
        "Shop closed",
        now + 500,
    ))
    .expect("skip");
    assert_eq!(skipped.stop_status, StopStatus::Skipped);

    for next in [
        DeliveryTaskStatus::EnRouteToPickup,
        DeliveryTaskStatus::PickedUp,
        DeliveryTaskStatus::InTransit,
    ] {
        block_on(DispatchService::transition_task_status(
            &store,
            &sink,
            &rider_actor,
            &task.id,
            next,
            None,
            now + 600,
        ))
        .expect("transition");
    }

    // Wrong OTP, unsafe POD photo URL, and underpaid COD rejected
    let pod_url = format!("/cdn/{}/pod/parcel-1.webp", shop);
    assert!(matches!(
        block_on(DispatchService::complete_task_pod(
            &store,
            &sink,
            &rider_actor,
            CompleteTaskPodInput {
                task_id: task.id.clone(),
                stop_id: None,
                otp_attempt: Some("0000".into()),
                pod_photo_url: Some(pod_url.clone()),
                pod_signature_ref: None,
                pod_coord: Some(drop_near),
                cod_collected_minor: Paise(49_900),
                cod_settlement_mode: CodSettlementMode::Cash,
            },
            now + 700,
        )),
        Err(EngineError::Unauthorized(_))
    ));
    assert!(matches!(
        block_on(DispatchService::complete_task_pod(
            &store,
            &sink,
            &rider_actor,
            CompleteTaskPodInput {
                task_id: task.id.clone(),
                stop_id: None,
                otp_attempt: Some("4829".into()),
                pod_photo_url: Some("javascript:alert(1)".into()),
                pod_signature_ref: None,
                pod_coord: Some(drop_near),
                cod_collected_minor: Paise(49_900),
                cod_settlement_mode: CodSettlementMode::Cash,
            },
            now + 750,
        )),
        Err(EngineError::Validation { code: "INVALID_POD_PHOTO_URL", .. })
    ));
    assert!(matches!(
        block_on(DispatchService::complete_task_pod(
            &store,
            &sink,
            &rider_actor,
            CompleteTaskPodInput {
                task_id: task.id.clone(),
                stop_id: None,
                otp_attempt: Some("4829".into()),
                pod_photo_url: Some(pod_url.clone()),
                pod_signature_ref: None,
                pod_coord: Some(drop_near),
                cod_collected_minor: Paise(1_000),
                cod_settlement_mode: CodSettlementMode::Cash,
            },
            now + 800,
        )),
        Err(EngineError::Validation { code: "COD_AMOUNT_MISMATCH", .. })
    ));

    // Valid Open-Box OTP POD completion -> DELIVERED + scrubbed live GPS + DeliveryPodCaptured
    let done = block_on(DispatchService::complete_task_pod(
        &store,
        &sink,
        &rider_actor,
        CompleteTaskPodInput {
            task_id: task.id.clone(),
            stop_id: Some(reordered.get(1).expect("near").id.clone()),
            otp_attempt: Some("4829".into()),
            pod_photo_url: Some(pod_url),
            pod_signature_ref: Some("sig-01".into()),
            pod_coord: Some(drop_near),
            cod_collected_minor: Paise(49_900),
            cod_settlement_mode: CodSettlementMode::Cash,
        },
        now + 900,
    ))
    .expect("complete pod");
    assert_eq!(done.task_status, DeliveryTaskStatus::Delivered);
    assert!(done.otp_verified);
    assert!(done.last_lat_e7.is_none());
    assert!(done.last_lng_e7.is_none());
    assert!(sink.events.borrow().iter().any(|e| matches!(
        e,
        DomainEvent::DeliveryPodCaptured { delivery_task_id, otp_verified: true, has_photo: true, .. }
            if delivery_task_id == &task.id
    )));

    // Shift can now end cleanly
    let ended = block_on(FleetService::end_shift(&store, &rider_actor, &shift.id, now + 1_000))
        .expect("end shift");
    assert_eq!(ended.shift_status, "ENDED");
    let rider_after = block_on(FleetService::get_rider(&store, &owner, &rider.id))
        .expect("get rider")
        .expect("exists");
    assert_eq!(rider_after.shift_status, RiderShiftStatus::Offline);

    // COD -> UPI swap zeroes collectable_cod_minor idempotently
    let cod_ful = FulfillmentId::new();
    let cod_task = block_on(DispatchService::create_delivery_task(
        &store,
        &sink,
        &owner,
        CreateDeliveryTaskInput {
            seller_id: None,
            fulfillment_id: cod_ful.clone(),
            order_id: Some(OrderId::new()),
            order_group_id: None,
            stock_location_id: None,
            task_kind: DeliveryTaskKind::ForwardDelivery,
            pickup_coord: pickup,
            drop_coord: drop_near,
            drop_pin: None,
            promised_arrival_ms: None,
            weight_grams: 1_000,
            collectable_cod_minor: Paise(75_000),
            otp_raw: None,
            stops: vec![],
        },
        now + 1_100,
    ))
    .expect("cod task");
    assert!(block_on(DispatchService::sync_cod_swapped_to_upi(
        &store, &sink, &owner, &cod_ful, now + 1_200,
    ))
    .expect("swap 1"));
    assert!(!block_on(DispatchService::sync_cod_swapped_to_upi(
        &store, &sink, &owner, &cod_ful, now + 1_300,
    ))
    .expect("swap 2 idempotent"));
    let updated = block_on(DispatchService::get_task(&store, &owner, &cod_task.id))
        .expect("get")
        .expect("exists");
    assert_eq!(updated.collectable_cod_minor, Paise(0));
    assert_eq!(updated.cod_settlement_mode, CodSettlementMode::UpiSwapped);
}
