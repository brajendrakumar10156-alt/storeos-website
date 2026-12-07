//! Real SQLite (`rusqlite`) TDD tests for `storeos-tracking` Task 5:
//! schema migrations, `CoordE7` math, geohash, polyline5/6, anti-spoof, ETA & lock-partitioned optimizer.
#![allow(clippy::expect_used)]

use crate::anti_spoof::{evaluate_ping, SpoofCheckConfig};
use crate::eta_engine::estimate_eta;
use crate::geo_e7::{
    bearing_deg, decode_polyline, distance_meters_i128, encode_polyline, geohash_encode,
    point_to_segment_distance_m, CoordE7,
};
use crate::migrations::{apply_migrations, SCHEMA_VERSION};
use crate::models_telemetry::{PingStatus, SpoofReason, TrackPingInput};
use crate::route_optimizer::{optimize_route_stops, StopCandidate};
use crate::test_sqlite::SqliteTestStore;
use futures::executor::block_on;

#[test]
fn task5_schema_geo_e7_antispoof_eta_and_route_optimizer_work() {
    assert_eq!(SCHEMA_VERSION, 1);
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("migrations v1");
    block_on(apply_migrations(&store, 2_000)).expect("migrations idempotent");

    for tbl in [
        "riders",
        "rider_vehicles",
        "rider_shifts",
        "delivery_tasks",
        "delivery_task_stops",
        "rider_location_pings",
        "geofence_events",
        "route_trail_archives",
        "masked_phone_sessions",
        "telephony_relay_configs",
    ] {
        assert!(store.table_exists(tbl), "missing table {tbl}");
    }

    // Bengaluru MG Road -> Indiranagar (~4.2 km)
    let a = CoordE7::new(129_756_000, 776_066_000).expect("a");
    let b = CoordE7::new(129_784_000, 776_408_000).expect("b");
    let dist_m = distance_meters_i128(a, b);
    assert!((3_500..=4_500).contains(&dist_m), "dist={dist_m}");

    let brg = bearing_deg(a, b);
    assert!((70..=95).contains(&brg), "expected ENE bearing, got {brg}");

    let gh = geohash_encode(a, 7).expect("geohash");
    assert_eq!(gh.len(), 7);
    assert!(gh.starts_with("tdr"), "Bengaluru geohash={gh}");

    let mid = CoordE7::new(129_770_000, 776_230_000).expect("mid");
    for prec in [5_u8, 6_u8] {
        let enc = encode_polyline(&[a, mid, b], prec).expect("enc");
        let dec = decode_polyline(&enc, prec).expect("dec");
        assert_eq!(dec.len(), 3);
        let err_m = distance_meters_i128(*dec.last().expect("last"), b);
        assert!(err_m <= 15, "polyline{prec} drift={err_m}m");
    }

    let off = CoordE7::new(129_770_000, 776_230_000).expect("off");
    let perp = point_to_segment_distance_m(off, a, b);
    assert!(perp <= 150, "midpoint close to line: {perp}m");

    // Anti-spoof checks: mock location, low accuracy, stale ts, teleport jump, valid ping, jitter
    let cfg = SpoofCheckConfig::default();
    let prev = TrackPingInput {
        coord: a,
        speed_cms: 800,
        heading_deg: 80,
        accuracy_m: 12,
        battery_pct: 90,
        is_mock_location: false,
        seq_no: 1,
        recorded_at_ms: 100_000,
    };
    let mock_bad = TrackPingInput { is_mock_location: true, recorded_at_ms: 105_000, seq_no: 2, ..prev.clone() };
    assert_eq!(evaluate_ping(&cfg, Some(&prev), &mock_bad).status, PingStatus::Spoofed);
    assert_eq!(evaluate_ping(&cfg, Some(&prev), &mock_bad).spoof_reason, Some(SpoofReason::MockLocationFlag));

    let low_acc = TrackPingInput { accuracy_m: 250, recorded_at_ms: 105_000, seq_no: 2, ..prev.clone() };
    assert_eq!(evaluate_ping(&cfg, Some(&prev), &low_acc).spoof_reason, Some(SpoofReason::LowAccuracy));

    let stale = TrackPingInput { recorded_at_ms: 99_000, seq_no: 2, ..prev.clone() };
    assert_eq!(evaluate_ping(&cfg, Some(&prev), &stale).spoof_reason, Some(SpoofReason::StaleTimestamp));

    let teleport = TrackPingInput {
        coord: CoordE7::new(190_760_000, 728_777_000).expect("mum"),
        recorded_at_ms: 105_000,
        seq_no: 2,
        ..prev.clone()
    };
    assert_eq!(evaluate_ping(&cfg, Some(&prev), &teleport).spoof_reason, Some(SpoofReason::TeleportJump));

    let normal = TrackPingInput {
        coord: CoordE7::new(129_756_600, 776_072_000).expect("next"),
        recorded_at_ms: 110_000,
        seq_no: 2,
        ..prev.clone()
    };
    let norm_out = evaluate_ping(&cfg, Some(&prev), &normal);
    assert_eq!(norm_out.status, PingStatus::Accepted);

    let jitter = TrackPingInput {
        coord: CoordE7::new(129_756_610, 776_072_010).expect("jit"),
        recorded_at_ms: 115_000,
        seq_no: 3,
        ..normal.clone()
    };
    assert_eq!(evaluate_ping(&cfg, Some(&normal), &jitter).status, PingStatus::Stationary);

    // Pure integer ETA engine
    let eta = estimate_eta(a, b, 800, 1, 13_500, 1_000_000, Some(1_050_000)).expect("eta");
    assert!(eta.eta_secs > 300);
    assert!(eta.sla_breached);

    // Lock-partitioned stop optimizer keeps locked anchors at exact indices
    let s1 = StopCandidate { id: "s1".into(), coord: CoordE7::new(129_900_000, 776_500_000).expect("s1"), locked: false, original_seq: 1 };
    let s2 = StopCandidate { id: "s2".into(), coord: CoordE7::new(129_758_000, 776_080_000).expect("s2"), locked: false, original_seq: 2 };
    let lock = StopCandidate { id: "anchor".into(), coord: b, locked: true, original_seq: 3 };
    let s4 = StopCandidate { id: "s4".into(), coord: CoordE7::new(129_820_000, 776_600_000).expect("s4"), locked: false, original_seq: 4 };
    let opt = optimize_route_stops(a, &[s1, s2, lock, s4]).expect("opt");
    assert_eq!(opt.len(), 4);
    assert_eq!(opt.first().expect("first").id, "s2");
    assert_eq!(opt.get(2).expect("lock").id, "anchor");
    assert_eq!(opt.get(2).expect("lock").sequence_no, 3);
}
