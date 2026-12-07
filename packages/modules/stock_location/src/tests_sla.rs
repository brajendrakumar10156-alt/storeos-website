//! Real SQLite (`rusqlite` + `RaceSqlStore`) IST cutoff, half-day, weekly-off,
//! holiday calendar OCC race, and `MAX_HOLIDAY_LOOKAHEAD_DAYS = 30` guard tests.
#![allow(clippy::expect_used)]

use crate::geo_ops::{
    get_location_geo, set_location_geofence, CoordE7, GeofenceRuleInput, GeofenceZoneKind,
    SetLocationGeofenceInput,
};
use crate::migrations::apply_migrations;
use crate::routing_geo::{resolve_nearest_dark_stores, ResolveGeoDestinationInput};
use crate::sla::{
    compute_location_promised_edd, compute_promised_edd_window,
    compute_promised_edd_window_with_half_day, list_location_holidays, upsert_location_holiday,
    LocationHolidayRule, StockLocationHolidayInput, MAX_HOLIDAY_LOOKAHEAD_DAYS, WEEKLY_OFF_ALL,
    WEEKLY_OFF_SUN,
};
use crate::test_sqlite::{owner_ctx, storefront_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore};
use crate::{CreateStockLocationInput, LocationKind, StockLocationService};
use chrono::{FixedOffset, TimeZone};
use futures::executor::block_on;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{EngineError, ShopId};

fn ist_ms(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> i64 {
    let ist = FixedOffset::east_opt(19_800).expect("ist");
    ist.with_ymd_and_hms(y, m, d, hh, mm, 0)
        .single()
        .expect("valid ist dt")
        .timestamp_millis()
}

#[test]
fn ist_cutoff_half_day_weekly_off_and_30_day_holiday_guard_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());

    let hub = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Mumbai Cutoff Hub".to_string(),
            dispatch_cutoff_hour_ist: Some(16),
            ..Default::default()
        },
        1_100,
    ))
    .expect("hub");

    let before_cutoff = compute_promised_edd_window(
        ist_ms(2026, 12, 7, 15, 59),
        16,
        &[],
        WEEKLY_OFF_SUN,
        1,
        2,
    )
    .expect("before");
    assert_eq!(before_cutoff.dispatch_day_yyyymmdd, 20_261_207);
    assert!(!before_cutoff.shifted_by_cutoff_or_holiday);

    let at_cutoff = compute_promised_edd_window(
        ist_ms(2026, 12, 7, 16, 0),
        16,
        &[],
        WEEKLY_OFF_SUN,
        1,
        2,
    )
    .expect("at");
    assert_eq!(at_cutoff.dispatch_day_yyyymmdd, 20_261_208);
    assert!(at_cutoff.shifted_by_cutoff_or_holiday);

    let rules = vec![
        LocationHolidayRule {
            holiday_date_yyyymmdd: 20_261_212,
            is_half_day: true,
            is_weekly_off: false,
        },
        LocationHolidayRule {
            holiday_date_yyyymmdd: 20_261_214,
            is_half_day: false,
            is_weekly_off: false,
        },
    ];
    let half_day_late = compute_promised_edd_window_with_half_day(
        ist_ms(2026, 12, 12, 13, 0),
        16,
        13,
        &rules,
        WEEKLY_OFF_SUN,
        1,
        3,
    )
    .expect("half day shift");
    assert_eq!(half_day_late.dispatch_day_yyyymmdd, 20_261_215);
    assert_eq!(half_day_late.effective_cutoff_hour_ist, 13);

    assert_eq!(MAX_HOLIDAY_LOOKAHEAD_DAYS, 30);
    let blocked = compute_promised_edd_window(
        ist_ms(2026, 12, 7, 10, 0),
        16,
        &[],
        WEEKLY_OFF_ALL,
        1,
        2,
    );
    assert!(matches!(
        blocked,
        Err(EngineError::Validation { code: "NO_WORKING_DISPATCH_DAY", .. })
    ));

    let saved_h = block_on(upsert_location_holiday(
        &store,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: Some(hub.id.clone()),
            holiday_date_yyyymmdd: 20_261_208,
            is_half_day: false,
            is_weekly_off: false,
            label: "Local Inventory Audit".to_string(),
            expected_version: None,
        },
        2_000,
    ))
    .expect("upsert holiday");
    assert_eq!(saved_h.version, 1);

    let updated_h = block_on(upsert_location_holiday(
        &store,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: Some(hub.id.clone()),
            holiday_date_yyyymmdd: 20_261_208,
            is_half_day: true,
            is_weekly_off: false,
            label: "Half Day Dispatch".to_string(),
            expected_version: Some(1),
        },
        2_500,
    ))
    .expect("update holiday");
    assert_eq!(updated_h.version, 2);

    let listed = block_on(list_location_holidays(
        &store,
        &owner,
        Some(&hub.id),
        Some(20_261_201),
        Some(20_261_231),
    ))
    .expect("list holidays");
    assert_eq!(listed.len(), 1);

    let win = block_on(compute_location_promised_edd(
        &store,
        &owner,
        &hub.id,
        ist_ms(2026, 12, 8, 14, 0),
        Some(13),
        WEEKLY_OFF_SUN,
        1,
        2,
    ))
    .expect("location sla");
    assert_eq!(win.dispatch_day_yyyymmdd, 20_261_209);
}

#[test]
fn holiday_upsert_occ_race_aborts_cleanly_on_real_sqlite() {
    let inner = SqliteTestStore::new();
    block_on(apply_migrations(&inner, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());

    let h = block_on(upsert_location_holiday(
        &inner,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: None,
            holiday_date_yyyymmdd: 20_261_225,
            is_half_day: false,
            is_weekly_off: false,
            label: "Christmas".to_string(),
            expected_version: None,
        },
        1_100,
    ))
    .expect("seed holiday");
    let outbox_before = inner.count_outbox(&shop);

    let race_store = RaceSqlStore::new(inner);
    race_store.arm_once(SqlStmt::new(
        "UPDATE stock_location_holidays SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&h.id).into()],
    ));
    let race_err = block_on(upsert_location_holiday(
        &race_store,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: None,
            holiday_date_yyyymmdd: 20_261_225,
            is_half_day: true,
            is_weekly_off: false,
            label: "Christmas Half Day".to_string(),
            expected_version: Some(1),
        },
        2_000,
    ));
    assert!(matches!(race_err, Err(EngineError::Conflict { .. })));
    assert_eq!(race_store.inner.count_outbox(&shop), outbox_before);
}

#[test]
fn child_geofence_zone_strict_filter_and_cross_tenant_isolation_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop, None);
    let dest = CoordE7::new(129_760_000, 776_400_000).expect("dest");
    let far = CoordE7::new(130_500_000, 777_500_000).expect("far");

    let near_retail = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Child Zone Store".to_string(),
            location_kind: Some(LocationKind::RetailStore),
            priority_rank: Some(2),
            ..Default::default()
        },
        1_200,
    ))
    .expect("child store");
    block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &near_retail.id,
        SetLocationGeofenceInput {
            coord: Some(dest),
            geofence_radius_m: None,
            geofence_polygon: None,
            address_coord: None,
            zones: vec![GeofenceRuleInput {
                name: "Express 500m".to_string(),
                zone_kind: GeofenceZoneKind::Radius,
                radius_m: Some(500),
                polygon: Vec::new(),
                priority_rank: Some(1),
                is_active: Some(true),
            }],
            replace_zones: true,
            expected_version: Some(1),
        },
        1_300,
    ))
    .expect("child zone");

    let far_retail = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Far Retail Store".to_string(),
            location_kind: Some(LocationKind::RetailStore),
            priority_rank: Some(1),
            ..Default::default()
        },
        1_400,
    ))
    .expect("far store");
    block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &far_retail.id,
        SetLocationGeofenceInput {
            coord: Some(far),
            geofence_radius_m: Some(250_000),
            geofence_polygon: None,
            address_coord: None,
            zones: Vec::new(),
            replace_zones: false,
            expected_version: Some(1),
        },
        1_500,
    ))
    .expect("far zone");

    let other_owner = owner_ctx(ShopId::new());
    assert!(matches!(
        block_on(get_location_geo(&store, &other_owner, &near_retail.id)),
        Err(EngineError::NotFound { .. })
    ));

    let res = block_on(resolve_nearest_dark_stores(
        &store,
        &buyer,
        &ResolveGeoDestinationInput {
            sales_channel_id: None,
            country_code: "IN".to_string(),
            postal_code: None,
            destination_coord: Some(dest),
            location_kinds: vec![LocationKind::RetailStore],
            cod_blocked_pins: Vec::new(),
            max_distance_m: Some(2_000),
            include_pincode_fallback: Some(false),
        },
    ))
    .expect("strict resolve");
    assert_eq!(res.len(), 1);
    assert_eq!(res.first().map(|c| &c.location.id), Some(&near_retail.id));
    assert_eq!(res.first().and_then(|c| c.matched_geofence_name.as_deref()), Some("Express 500m"));

    // Hyperlocal geofence without radius or polygon fails closed
    let empty_hyper = block_on(set_location_geofence(
        &store,
        &sink,
        &owner,
        &near_retail.id,
        SetLocationGeofenceInput {
            coord: None,
            geofence_radius_m: None,
            geofence_polygon: None,
            address_coord: None,
            zones: vec![GeofenceRuleInput {
                name: "Empty Hyperlocal".to_string(),
                zone_kind: GeofenceZoneKind::Hyperlocal,
                radius_m: None,
                polygon: Vec::new(),
                priority_rank: Some(1),
                is_active: Some(true),
            }],
            replace_zones: false,
            expected_version: Some(2),
        },
        1_600,
    ));
    assert!(matches!(
        empty_hyper,
        Err(EngineError::Validation { code: "INVALID_GEOFENCE_HYPERLOCAL", .. })
    ));

    // When postal_code is None and max_distance_m is None, default fallback must not return unmatched far stores
    let no_pin_res = block_on(resolve_nearest_dark_stores(
        &store,
        &buyer,
        &ResolveGeoDestinationInput {
            sales_channel_id: None,
            country_code: "IN".to_string(),
            postal_code: None,
            destination_coord: Some(CoordE7::new(129_760_000, 776_400_000).expect("dest2")),
            location_kinds: vec![LocationKind::RetailStore],
            cod_blocked_pins: Vec::new(),
            max_distance_m: None,
            include_pincode_fallback: None,
        },
    ))
    .expect("no-pin resolve");
    // Both near_retail (0m) and far_retail (within 250km radius) match geofence; ordered by distance_m ASC
    assert_eq!(no_pin_res.len(), 2);
    assert_eq!(no_pin_res.first().map(|c| &c.location.id), Some(&near_retail.id));
    assert_eq!(no_pin_res.get(1).map(|c| &c.location.id), Some(&far_retail.id));

    // Unconfigured store with IN address outside geofence must NOT match via DEFAULT when postal_code is None
    let unconf_far = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Unconfigured Far Dark Store".to_string(),
            location_kind: Some(LocationKind::DarkStore),
            address: Some(crate::StockLocationAddressInput {
                address_1: "1 Outer Ring Rd".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560099".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_700,
    ))
    .expect("unconf");
    let ds_only = block_on(resolve_nearest_dark_stores(
        &store,
        &buyer,
        &ResolveGeoDestinationInput {
            sales_channel_id: None,
            country_code: "IN".to_string(),
            postal_code: None,
            destination_coord: Some(dest),
            location_kinds: vec![LocationKind::DarkStore],
            cod_blocked_pins: Vec::new(),
            max_distance_m: None,
            include_pincode_fallback: None,
        },
    ))
    .expect("ds only");
    assert!(
        ds_only.iter().all(|c| c.location.id != unconf_far.id),
        "unconfigured store must not match PincodeFallback when postal_code is None"
    );
}
