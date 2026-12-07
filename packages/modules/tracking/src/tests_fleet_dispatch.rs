//! Real SQLite (`rusqlite`) TDD integration tests for `storeos-tracking` Task 6 (Part 1):
//! fleet onboarding, sealed phone PII, monotonic odometer, shift overlaps,
//! canonical dual-lock dispatch (`DeliveryTaskDispatch -> RiderActiveClaim`), capacity & OCC race.
#![allow(clippy::expect_used)]

use crate::geo_e7::CoordE7;
use crate::migrations::apply_migrations;
use crate::models_fleet::{DeliveryTaskStatus, RiderStatus, StopKind, VehicleType};
use crate::models_telemetry::{
    AssignTaskInput, CreateDeliveryTaskInput, CreateRiderInput, CreateStopInput,
    CreateVehicleInput, StartShiftInput,
};
use crate::service_dispatch::DispatchService;
use crate::service_fleet::FleetService;
use crate::test_sqlite::{owner_ctx, rider_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::locking::{LinearizableLock, MemoryLockStore};
use storeos_kernel::types::{
    EngineError, FulfillmentId, LinearizableKey, LocationId, OrderId, Paise, RiderId,
    SecretString, ShopId, UserId,
};

#[test]
fn task6_fleet_shifts_canonical_locks_and_occ_race_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("migrations");
    let sink = RecordingEventSink::default();
    let locks = MemoryLockStore::new();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sealing_key = SecretString::new("0123456789abcdef0123456789abcdef");
    let now = 1_700_000_000_000_i64;

    // 1. Expired license rejected; active rider seals raw phone & stores masked phone only.
    let bad_rider = block_on(FleetService::create_rider(
        &store,
        &sink,
        &owner,
        Some(&sealing_key),
        CreateRiderInput {
            user_id: UserId::new(),
            seller_id: None,
            display_name: "Expired Driver".into(),
            phone_raw: "+919876543210".into(),
            license_no: Some("KA01-EXP".into()),
            license_expiry_ms: Some(now - 1_000),
        },
        now,
    ));
    assert!(matches!(
        bad_rider,
        Err(EngineError::Validation { code: "EXPIRED_DRIVER_LICENSE", .. })
    ));

    let rider = block_on(FleetService::create_rider(
        &store,
        &sink,
        &owner,
        Some(&sealing_key),
        CreateRiderInput {
            user_id: UserId::new(),
            seller_id: None,
            display_name: "Arjun Verma".into(),
            phone_raw: "+919876543210".into(),
            license_no: Some("KA03-2025-9988".into()),
            license_expiry_ms: Some(now + 86_400_000),
        },
        now,
    ))
    .expect("create rider");
    assert_eq!(rider.status, RiderStatus::Active);
    assert_eq!(rider.phone_masked, "+91-XXXXXX3210");

    let sealed_res = block_on(store.query_all(
        "SELECT phone_sealed FROM riders WHERE id = ?",
        vec![rider.id.as_str().into()],
    ))
    .expect("query phone_sealed");
    let sealed_txt = sealed_res
        .rows
        .first()
        .and_then(|r| r.get("phone_sealed"))
        .and_then(serde_json::Value::as_str)
        .expect("phone_sealed text");
    assert!(sealed_txt.starts_with("v2:"));
    assert!(!sealed_txt.contains("9876543210"));

    // 2. Vehicle creation + monotonic odometer regression guard
    let vehicle = block_on(FleetService::create_vehicle(
        &store,
        &owner,
        CreateVehicleInput {
            registration_no: "KA01EM1024".into(),
            vehicle_type: VehicleType::EvScooter,
            max_payload_grams: 15_000,
            max_volume_cm3: 60_000,
            current_odometer_meters: 12_000,
        },
        now,
    ))
    .expect("create vehicle");
    let v_up = block_on(FleetService::update_odometer(
        &store,
        &owner,
        &vehicle.id,
        14_500,
        vehicle.version,
        now + 10_000,
    ))
    .expect("monotonic odometer");
    assert_eq!(v_up.current_odometer_meters, 14_500);
    let odo_reg = block_on(FleetService::update_odometer(
        &store,
        &owner,
        &vehicle.id,
        14_400,
        v_up.version,
        now + 20_000,
    ));
    assert!(matches!(
        odo_reg,
        Err(EngineError::Validation { code: "ODOMETER_REGRESSION", .. })
    ));

    // 3. Create normal & overweight delivery tasks; OTP stored hashed
    let dark_loc = LocationId::new();
    let pickup = CoordE7::new(129_756_000, 776_066_000).expect("pickup");
    let drop_pt = CoordE7::new(129_760_000, 776_100_000).expect("drop");

    let heavy = block_on(DispatchService::create_delivery_task(
        &store,
        &sink,
        &owner,
        CreateDeliveryTaskInput {
            seller_id: None,
            fulfillment_id: FulfillmentId::new(),
            order_id: None,
            order_group_id: None,
            stock_location_id: Some(dark_loc.clone()),
            task_kind: crate::models_fleet::DeliveryTaskKind::ForwardDelivery,
            pickup_coord: pickup,
            drop_coord: drop_pt,
            drop_pin: Some("560001".into()),
            promised_arrival_ms: Some(now + 1_800_000),
            weight_grams: 20_000,
            collectable_cod_minor: Paise(0),
            otp_raw: None,
            stops: vec![],
        },
        now,
    ))
    .expect("heavy task");

    let task = block_on(DispatchService::create_delivery_task(
        &store,
        &sink,
        &owner,
        CreateDeliveryTaskInput {
            seller_id: None,
            fulfillment_id: FulfillmentId::new(),
            order_id: Some(OrderId::new()),
            order_group_id: None,
            stock_location_id: Some(dark_loc.clone()),
            task_kind: crate::models_fleet::DeliveryTaskKind::ForwardDelivery,
            pickup_coord: pickup,
            drop_coord: drop_pt,
            drop_pin: Some("560038".into()),
            promised_arrival_ms: Some(now + 1_800_000),
            weight_grams: 3_500,
            collectable_cod_minor: Paise(49_900),
            otp_raw: Some("4829".into()),
            stops: vec![CreateStopInput {
                stop_kind: StopKind::Drop,
                coord: drop_pt,
                radius_m: 100,
                address_summary: "12th Main Indiranagar".into(),
                customer_masked_phone: Some("+91-XXXXXX3210".into()),
                locked: false,
            }],
        },
        now,
    ))
    .expect("task");
    assert_eq!(task.task_status, DeliveryTaskStatus::PendingAssignment);
    assert!(task.otp_required);

    let assign_req = |tid: &storeos_kernel::types::DeliveryTaskId| AssignTaskInput {
        task_id: tid.clone(),
        rider_id: rider.id.clone(),
        vehicle_id: Some(vehicle.id.clone()),
    };

    // 4. Offline rider dispatch blocked; cross-rider & overlapping shifts blocked
    assert!(block_on(DispatchService::assign_task(
        &store,
        &locks,
        &sink,
        &owner,
        assign_req(&task.id),
        now + 100,
    ))
    .is_err());

    let other_rider = rider_ctx(shop.clone(), RiderId::new());
    let cross = block_on(FleetService::start_shift(
        &store,
        &other_rider,
        StartShiftInput {
            rider_id: rider.id.clone(),
            vehicle_id: Some(vehicle.id.clone()),
            stock_location_id: dark_loc.clone(),
            start_coord: Some(pickup),
        },
        now + 200,
    ));
    assert!(matches!(cross, Err(EngineError::Forbidden { .. })));

    let rider_actor = rider_ctx(shop.clone(), rider.id.clone());
    let shift = block_on(FleetService::start_shift(
        &store,
        &rider_actor,
        StartShiftInput {
            rider_id: rider.id.clone(),
            vehicle_id: Some(vehicle.id.clone()),
            stock_location_id: dark_loc,
            start_coord: Some(pickup),
        },
        now + 300,
    ))
    .expect("start shift");
    assert_eq!(shift.shift_status, "ACTIVE");
    let dup = block_on(FleetService::start_shift(
        &store,
        &rider_actor,
        StartShiftInput {
            rider_id: rider.id.clone(),
            vehicle_id: Some(vehicle.id.clone()),
            stock_location_id: shift.stock_location_id.clone(),
            start_coord: None,
        },
        now + 350,
    ));
    assert!(matches!(dup, Err(EngineError::Conflict { .. })));

    // 5. Payload cap guard + canonical lock leak test (`RiderActiveClaim` held -> task lock released!)
    let cap = block_on(DispatchService::assign_task(
        &store,
        &locks,
        &sink,
        &owner,
        assign_req(&heavy.id),
        now + 400,
    ));
    assert!(matches!(
        cap,
        Err(EngineError::Validation { code: "VEHICLE_CAPACITY_EXCEEDED", .. })
    ));

    let held_key = LinearizableKey::RiderActiveClaim {
        shop_id: shop.clone(),
        rider_id: rider.id.clone(),
    }
    .to_scoped_key()
    .expect("key");
    let held_owner = block_on(locks.acquire_lock(&held_key, 10))
        .expect("acq")
        .expect("owner");
    let lock_busy = block_on(DispatchService::assign_task(
        &store,
        &locks,
        &sink,
        &owner,
        assign_req(&task.id),
        now + 500,
    ));
    assert!(matches!(lock_busy, Err(EngineError::Conflict { .. })));
    assert!(block_on(locks.release_lock(&held_key, &held_owner)).expect("release"));

    // 6. Real RaceSqlStore OCC guard aborts batch cleanly if task mutated mid-flight
    let race = RaceSqlStore::new(store);
    race.arm_once(SqlStmt::new(
        "UPDATE delivery_tasks SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![shop.as_str().into(), task.id.as_str().into()],
    ));
    let occ_err = block_on(DispatchService::assign_task(
        &race,
        &locks,
        &sink,
        &owner,
        assign_req(&task.id),
        now + 550,
    ));
    assert!(matches!(occ_err, Err(EngineError::Conflict { .. })));

    // Retry cleanly succeeds -> proves neither task lock nor OCC left broken state!
    let assigned = block_on(DispatchService::assign_task(
        &race.inner,
        &locks,
        &sink,
        &owner,
        assign_req(&task.id),
        now + 600,
    ))
    .expect("assign after race");
    assert_eq!(assigned.task_status, DeliveryTaskStatus::Assigned);
    assert_eq!(assigned.assigned_rider_id.as_ref(), Some(&rider.id));
}
