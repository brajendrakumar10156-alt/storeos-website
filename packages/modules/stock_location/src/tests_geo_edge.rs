//! Real SQLite (`rusqlite`) regression tests for duplicate `location_kinds` dedup
//! and `max_distance_m` coord-less exclusion in `resolve_nearest_dark_stores`.
#![allow(clippy::expect_used)]

use crate::geo_ops::{set_location_geofence, CoordE7, SetLocationGeofenceInput};
use crate::migrations::apply_migrations;
use crate::routing_geo::{resolve_nearest_dark_stores, GeoMatchKind, ResolveGeoDestinationInput};
use crate::test_sqlite::{owner_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use crate::{
    CreateStockLocationInput, LocationKind, ServiceZoneRuleInput, StockLocationAddressInput,
    StockLocationService,
};
use futures::executor::block_on;
use storeos_kernel::types::ShopId;

#[test]
fn geo_routing_dedups_duplicate_kinds_and_excludes_coordless_under_max_distance() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop, None);
    let dest = CoordE7::new(129_760_000, 776_400_000).expect("dest");

    let ds = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Active Dark Store".to_string(),
            location_kind: Some(LocationKind::DarkStore),
            ..Default::default()
        },
        1_100,
    ))
    .expect("ds");
    block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &ds.id,
        SetLocationGeofenceInput {
            coord: Some(dest),
            geofence_radius_m: Some(3_000),
            geofence_polygon: None,
            address_coord: None,
            zones: Vec::new(),
            replace_zones: false,
            expected_version: Some(1),
        },
        1_200,
    ))
    .expect("ds geo");

    let wh_no_coord = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Coordless Pincode Warehouse".to_string(),
            location_kind: Some(LocationKind::Warehouse),
            address: Some(StockLocationAddressInput {
                address_1: "Peenya".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560038".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_300,
    ))
    .expect("wh");
    block_on(StockLocationService::upsert_service_zones(
        &store,
        &sink,
        &owner,
        &wh_no_coord.id,
        vec![ServiceZoneRuleInput {
            country_code: "IN".to_string(),
            postal_prefix: "560038".to_string(),
            is_active: Some(true),
            ..Default::default()
        }],
        true,
        1_400,
    ))
    .expect("wh zone");

    // >8 duplicate location_kinds must still filter strictly to DarkStore (not drop IN clause)
    let dedup_res = block_on(resolve_nearest_dark_stores(
        &store,
        &buyer,
        &ResolveGeoDestinationInput {
            sales_channel_id: None,
            country_code: "IN".to_string(),
            postal_code: Some("560038".to_string()),
            destination_coord: Some(dest),
            location_kinds: vec![LocationKind::DarkStore; 10],
            cod_blocked_pins: Vec::new(),
            max_distance_m: None,
            include_pincode_fallback: Some(true),
        },
    ))
    .expect("dedup kinds");
    assert_eq!(dedup_res.len(), 1);
    assert_eq!(dedup_res.first().map(|c| &c.location.id), Some(&ds.id));

    // When max_distance_m is None, coord-less warehouse matches via PincodeFallback
    let without_cap = block_on(resolve_nearest_dark_stores(
        &store,
        &buyer,
        &ResolveGeoDestinationInput {
            sales_channel_id: None,
            country_code: "IN".to_string(),
            postal_code: Some("560038".to_string()),
            destination_coord: Some(dest),
            location_kinds: vec![LocationKind::DarkStore, LocationKind::Warehouse],
            cod_blocked_pins: Vec::new(),
            max_distance_m: None,
            include_pincode_fallback: Some(true),
        },
    ))
    .expect("without cap");
    assert_eq!(without_cap.len(), 2);
    assert_eq!(
        without_cap.get(1).map(|c| c.match_kind),
        Some(GeoMatchKind::PincodeFallback)
    );

    // When max_distance_m is Some(...), coord-less warehouse (distance_m: None) is excluded
    let with_cap = block_on(resolve_nearest_dark_stores(
        &store,
        &buyer,
        &ResolveGeoDestinationInput {
            sales_channel_id: None,
            country_code: "IN".to_string(),
            postal_code: Some("560038".to_string()),
            destination_coord: Some(dest),
            location_kinds: vec![LocationKind::DarkStore, LocationKind::Warehouse],
            cod_blocked_pins: Vec::new(),
            max_distance_m: Some(5_000),
            include_pincode_fallback: Some(true),
        },
    ))
    .expect("with cap");
    assert_eq!(with_cap.len(), 1);
    assert_eq!(with_cap.first().map(|c| &c.location.id), Some(&ds.id));
}
