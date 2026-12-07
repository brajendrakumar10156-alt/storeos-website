//! Real SQLite (`rusqlite` + `RaceSqlStore`) suite for `storeos-stock-location` `v2`:
//! `v1 -> v2` incremental migration, pure-`i128` `CoordE7`/`angle_nrad` geometry, geofence OCC, & routing.
#![allow(clippy::expect_used)]

use crate::geo_ops::{
    atan2_scaled, cos_scaled, deg_e7_to_nrad, distance_meters_i128, get_location_geo,
    is_point_in_polygon_i128, is_point_in_radius_m, isqrt_u128, set_location_geofence, sin_scaled,
    CoordE7, GeofenceRuleInput, GeofenceZoneKind, SetLocationGeofenceInput, TRIG_SCALE,
};
use crate::migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
use crate::routing_geo::{resolve_nearest_dark_stores, GeoMatchKind, ResolveGeoDestinationInput};
use crate::test_sqlite::{owner_ctx, storefront_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore};
use crate::{
    CreateStockLocationInput, LocationKind, ServiceZoneRuleInput, StockLocationAddressInput,
    StockLocationService,
};
use futures::executor::block_on;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{EngineError, ShopId};
use storeos_mod_common::apply_module_migrations;

#[test]
fn v1_to_v2_migration_is_incremental_and_idempotent_on_real_sqlite() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());

    assert_eq!(SCHEMA_VERSION, 2);
    block_on(apply_module_migrations(&store, MODULE_KEY, 1, DDL_STATEMENTS, 1_000))
        .expect("seed v1 schema");

    let created_v1 = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "Legacy V1 Hub".to_string(),
            location_kind: Some(LocationKind::Warehouse),
            address: Some(StockLocationAddressInput {
                address_1: "10 MG Road".to_string(),
                city: Some("Bengaluru".to_string()),
                country_code: "IN".to_string(),
                postal_code: Some("560001".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_100,
    ))
    .expect("v1 create");

    assert!(!store.table_exists("stock_location_geofences"));
    assert!(!store.table_exists("stock_location_holidays"));

    block_on(apply_migrations(&store, 2_000)).expect("upgrade v1 -> v2");
    block_on(apply_migrations(&store, 3_000)).expect("idempotent v2");

    assert!(store.table_exists("stock_location_geofences"));
    assert!(store.table_exists("stock_location_holidays"));
    assert!(store.index_exists("idx_sloc_holidays_unique"));
    assert!(store.column_exists("stock_location_addresses", "lat_e7"));
    assert!(store.column_exists("stock_location_addresses", "lng_e7"));
    assert!(store.column_exists("stock_location_addresses", "geolocalized_at_ms"));
    assert!(store.column_exists("stock_locations", "lat_e7"));
    assert!(store.column_exists("stock_locations", "lng_e7"));
    assert!(store.column_exists("stock_locations", "geofence_radius_m"));
    assert!(store.column_exists("stock_locations", "geofence_polygon_json"));

    let fetched = block_on(StockLocationService::retrieve_stock_location(
        &store,
        &ctx,
        &created_v1.id,
        false,
        true,
    ))
    .expect("v1 row intact");
    assert_eq!(fetched.name, "Legacy V1 Hub");
}

#[test]
fn pure_i128_geo_math_bounds_trig_distance_and_pip_are_accurate() {
    assert!(CoordE7::new(900_000_001, 0).is_err());
    assert!(CoordE7::new(-900_000_001, 0).is_err());
    assert!(CoordE7::new(0, 1_800_000_001).is_err());
    assert!(CoordE7::new(0, -1_800_000_001).is_err());
    assert!(CoordE7::new(129_716_000, 775_946_000).is_ok());

    assert_eq!(isqrt_u128(0), 0);
    assert_eq!(isqrt_u128(15), 3);
    assert_eq!(isqrt_u128(16), 4);
    assert_eq!(isqrt_u128(1_000_000_000_000_000_000), 1_000_000_000);
    assert_eq!(isqrt_u128(u128::MAX), u128::from(u64::MAX));

    assert_eq!(sin_scaled(0), 0);
    assert_eq!(cos_scaled(0), TRIG_SCALE);
    assert!((sin_scaled(deg_e7_to_nrad(300_000_000)) - 500_000_000).abs() <= 5);
    assert!((cos_scaled(deg_e7_to_nrad(600_000_000)) - 500_000_000).abs() <= 5);
    assert!((sin_scaled(deg_e7_to_nrad(900_000_000)) - TRIG_SCALE).abs() <= 5);
    assert!(cos_scaled(deg_e7_to_nrad(900_000_000)).abs() <= 5);

    let a45 = atan2_scaled(1_000_000, 1_000_000);
    assert!((a45 - 785_398_163_i128).abs() <= 5);

    let mg_rd = CoordE7::new(129_756_000, 776_066_000).expect("mg");
    let indiranagar = CoordE7::new(129_784_000, 776_408_000).expect("ind");
    let short_m = distance_meters_i128(mg_rd, indiranagar);
    assert!((3_650..=3_800).contains(&short_m), "short_m={short_m}");
    assert!(is_point_in_radius_m(mg_rd, indiranagar, 4_000));
    assert!(!is_point_in_radius_m(mg_rd, indiranagar, 3_500));

    let delhi = CoordE7::new(286_139_000, 772_090_000).expect("del");
    let mumbai = CoordE7::new(190_760_000, 728_777_000).expect("bom");
    let long_m = distance_meters_i128(delhi, mumbai);
    assert!((1_145_000..=1_160_000).contains(&long_m), "long_m={long_m}");

    let concave = vec![
        CoordE7::new(0, 0).expect("v0"),
        CoordE7::new(0, 100_000).expect("v1"),
        CoordE7::new(50_000, 100_000).expect("v2"),
        CoordE7::new(50_000, 50_000).expect("v3"),
        CoordE7::new(100_000, 50_000).expect("v4"),
        CoordE7::new(100_000, 0).expect("v5"),
    ];
    assert!(is_point_in_polygon_i128(CoordE7::new(25_000, 25_000).expect("p"), &concave));
    assert!(is_point_in_polygon_i128(CoordE7::new(0, 50_000).expect("edge"), &concave));
    assert!(!is_point_in_polygon_i128(CoordE7::new(75_000, 75_000).expect("notch"), &concave));
    assert!(!is_point_in_polygon_i128(CoordE7::new(120_000, 10_000).expect("out"), &concave));
}

#[test]
fn geofence_occ_race_aborts_atomically_without_partial_writes() {
    let inner = SqliteTestStore::new();
    block_on(apply_migrations(&inner, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());

    let hub = block_on(StockLocationService::create_stock_location(
        &inner,
        &sink,
        &ctx,
        CreateStockLocationInput {
            name: "Koramangala Dark Store".to_string(),
            location_kind: Some(LocationKind::DarkStore),
            ..Default::default()
        },
        1_100,
    ))
    .expect("create hub");

    let race_store = RaceSqlStore::new(inner);
    race_store.arm_once(SqlStmt::new(
        "UPDATE stock_locations SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&hub.id).into()],
    ));

    let err = block_on(set_location_geofence(
        &race_store,
        &sink,
        &ctx,
        &hub.id,
        SetLocationGeofenceInput {
            coord: Some(CoordE7::new(129_352_000, 776_245_000).expect("c")),
            geofence_radius_m: Some(3_000),
            geofence_polygon: None,
            address_coord: None,
            zones: vec![GeofenceRuleInput {
                name: "Primary 3km".to_string(),
                zone_kind: GeofenceZoneKind::Radius,
                radius_m: Some(3_000),
                polygon: Vec::new(),
                priority_rank: Some(10),
                is_active: Some(true),
            }],
            replace_zones: true,
            expected_version: Some(1),
        },
        2_000,
    ));
    assert!(matches!(err, Err(EngineError::Conflict { .. })));

    let geofence_count = race_store.inner.query_i64(
        "SELECT COUNT(*) FROM stock_location_geofences WHERE shop_id = ? AND stock_location_id = ?",
        &[(&shop).into(), (&hub.id).into()],
    );
    assert_eq!(geofence_count, 0, "OCC abort must prevent child geofence inserts");
    let db_ver = race_store.inner.query_i64(
        "SELECT version FROM stock_locations WHERE id = ?",
        &[(&hub.id).into()],
    );
    assert_eq!(db_ver, 2, "racer version must remain intact");
}

#[test]
fn nearest_dark_store_routing_prefers_geofence_distance_and_falls_back_to_pincode() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop.clone(), None);

    let ds_poly = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Indiranagar Poly Dark Store".to_string(),
            location_kind: Some(LocationKind::DarkStore),
            priority_rank: Some(20),
            address: Some(StockLocationAddressInput {
                address_1: "12th Main".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560038".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_100,
    ))
    .expect("poly ds");

    let ds_radius = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "HSR Radius Dark Store".to_string(),
            location_kind: Some(LocationKind::DarkStore),
            priority_rank: Some(5),
            address: Some(StockLocationAddressInput {
                address_1: "27th Main".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560102".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_200,
    ))
    .expect("radius ds");

    let wh_pin = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Peenya Pincode Warehouse".to_string(),
            location_kind: Some(LocationKind::Warehouse),
            priority_rank: Some(1),
            address: Some(StockLocationAddressInput {
                address_1: "Peenya Phase 2".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560058".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_300,
    ))
    .expect("wh");

    let ind_center = CoordE7::new(129_784_000, 776_408_000).expect("ind");
    let ind_poly = vec![
        CoordE7::new(129_600_000, 776_200_000).expect("p0"),
        CoordE7::new(129_600_000, 776_650_000).expect("p1"),
        CoordE7::new(130_000_000, 776_650_000).expect("p2"),
        CoordE7::new(130_000_000, 776_200_000).expect("p3"),
    ];
    let geo_saved = block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &ds_poly.id,
        SetLocationGeofenceInput {
            coord: Some(ind_center),
            geofence_radius_m: Some(5_000),
            geofence_polygon: Some(ind_poly),
            address_coord: Some(ind_center),
            zones: Vec::new(),
            replace_zones: false,
            expected_version: Some(1),
        },
        1_400,
    ))
    .expect("set poly");
    assert_eq!(geo_saved.geofence_polygon.len(), 4);

    let hsr_center = CoordE7::new(129_121_000, 776_446_000).expect("hsr");
    block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &ds_radius.id,
        SetLocationGeofenceInput {
            coord: Some(hsr_center),
            geofence_radius_m: Some(10_000),
            geofence_polygon: None,
            address_coord: None,
            zones: Vec::new(),
            replace_zones: false,
            expected_version: Some(1),
        },
        1_500,
    ))
    .expect("set radius");

    block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &wh_pin.id,
        SetLocationGeofenceInput {
            coord: Some(CoordE7::new(130_285_000, 775_197_000).expect("peenya")),
            geofence_radius_m: Some(1_000),
            geofence_polygon: None,
            address_coord: None,
            zones: Vec::new(),
            replace_zones: false,
            expected_version: Some(1),
        },
        1_550,
    ))
    .expect("set wh coord");
    block_on(StockLocationService::upsert_service_zones(
        &store,
        &sink,
        &owner,
        &wh_pin.id,
        vec![ServiceZoneRuleInput {
            country_code: "IN".to_string(),
            postal_prefix: "560".to_string(),
            state_code: Some("29".to_string()),
            cod_allowed: Some(true),
            zone_priority: Some(1),
            estimated_min_days: Some(1),
            estimated_max_days: Some(2),
            is_active: Some(true),
        }],
        true,
        1_600,
    ))
    .expect("wh zone");

    let dest = CoordE7::new(129_760_000, 776_400_000).expect("dest");
    let ranked = block_on(resolve_nearest_dark_stores(
        &store,
        &buyer,
        &ResolveGeoDestinationInput {
            sales_channel_id: None,
            country_code: "IN".to_string(),
            postal_code: Some("560038".to_string()),
            destination_coord: Some(dest),
            location_kinds: Vec::new(),
            cod_blocked_pins: Vec::new(),
            max_distance_m: None,
            include_pincode_fallback: Some(true),
        },
    ))
    .expect("resolve");

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked.first().map(|c| &c.location.id), Some(&ds_poly.id));
    assert_eq!(ranked.first().map(|c| c.match_kind), Some(GeoMatchKind::Polygon));
    assert_eq!(ranked.first().map(|c| c.geofence_matched), Some(true));
    assert_eq!(ranked.get(1).map(|c| &c.location.id), Some(&ds_radius.id));
    assert_eq!(ranked.get(1).map(|c| c.match_kind), Some(GeoMatchKind::Radius));
    assert_eq!(ranked.get(2).map(|c| &c.location.id), Some(&wh_pin.id));
    assert_eq!(ranked.get(2).map(|c| c.match_kind), Some(GeoMatchKind::PincodeFallback));
    assert_eq!(ranked.get(2).map(|c| c.geofence_matched), Some(false));
    assert!(ranked.first().and_then(|c| c.location.gstin_branch.as_ref()).is_none());

    let loaded_geo = block_on(get_location_geo(&store, &owner, &ds_poly.id)).expect("get geo");
    assert_eq!(loaded_geo.coord, Some(ind_center));
    assert_eq!(loaded_geo.address_coord, Some(ind_center));
}
