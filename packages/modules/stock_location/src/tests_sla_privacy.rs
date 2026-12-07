//! Real SQLite (`rusqlite`) regression tests for Iteration 2 SLA fixes:
//! storefront `is_private`/holiday privacy, IST midnight wrap, and year bounds consistency.
#![allow(clippy::expect_used)]

use crate::geo_ops::get_location_geo;
use crate::migrations::apply_migrations;
use crate::sla::{
    compute_location_promised_edd, compute_promised_edd_window, list_location_holidays,
    upsert_location_holiday, StockLocationHolidayInput, WEEKLY_OFF_SUN,
};
use crate::test_sqlite::{owner_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use crate::{CreateStockLocationInput, StockLocationService};
use chrono::{DateTime, FixedOffset, TimeZone};
use futures::executor::block_on;
use storeos_kernel::types::{CustomerId, EngineError, ShopId};

fn ist_ms(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> i64 {
    let ist = FixedOffset::east_opt(19_800).expect("ist");
    ist.with_ymd_and_hms(y, m, d, hh, mm, 0)
        .single()
        .expect("valid ist dt")
        .timestamp_millis()
}

#[test]
fn storefront_blocked_from_holidays_and_private_location_edd() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let guest = storefront_ctx(shop.clone(), None);
    let customer = storefront_ctx(shop, Some(CustomerId::new()));

    let priv_loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Private Vault Warehouse".to_string(),
            is_private: Some(true),
            dispatch_cutoff_hour_ist: Some(11),
            ..Default::default()
        },
        1_100,
    ))
    .expect("priv");

    let pub_loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Public Dark Store".to_string(),
            is_private: Some(false),
            dispatch_cutoff_hour_ist: Some(16),
            ..Default::default()
        },
        1_200,
    ))
    .expect("pub");

    block_on(upsert_location_holiday(
        &store,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: Some(priv_loc.id.clone()),
            holiday_date_yyyymmdd: 20_261_210,
            is_half_day: false,
            is_weekly_off: false,
            label: "INTERNAL_VAULT_AUDIT_SECRET".to_string(),
            expected_version: None,
        },
        1_300,
    ))
    .expect("priv holiday");
    block_on(upsert_location_holiday(
        &store,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: None,
            holiday_date_yyyymmdd: 20_261_211,
            is_half_day: false,
            is_weekly_off: false,
            label: "INTERNAL_SHOP_AUDIT".to_string(),
            expected_version: None,
        },
        1_400,
    ))
    .expect("shop holiday");

    for actor_ctx in [&guest, &customer] {
        assert!(matches!(
            block_on(StockLocationService::list_location_holidays(
                &store,
                actor_ctx,
                Some(&priv_loc.id),
                None,
                None,
            )),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            block_on(StockLocationService::list_location_holidays(
                &store, actor_ctx, None, None, None,
            )),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            block_on(StockLocationService::compute_location_promised_edd(
                &store,
                actor_ctx,
                &priv_loc.id,
                ist_ms(2026, 12, 10, 10, 0),
                Some(13),
                WEEKLY_OFF_SUN,
                1,
                2,
            )),
            Err(EngineError::NotFound { .. })
        ));
        assert!(matches!(
            block_on(get_location_geo(&store, actor_ctx, &priv_loc.id)),
            Err(EngineError::NotFound { .. })
        ));

        let pub_edd = block_on(StockLocationService::compute_location_promised_edd(
            &store,
            actor_ctx,
            &pub_loc.id,
            ist_ms(2026, 12, 10, 10, 0),
            Some(13),
            WEEKLY_OFF_SUN,
            1,
            2,
        ))
        .expect("public location edd allowed");
        assert_eq!(pub_edd.dispatch_day_yyyymmdd, 20_261_210);
    }

    let owner_holidays = block_on(list_location_holidays(
        &store,
        &owner,
        Some(&priv_loc.id),
        None,
        None,
    ))
    .expect("owner list holidays");
    assert_eq!(owner_holidays.len(), 2);
    let owner_priv_edd = block_on(compute_location_promised_edd(
        &store,
        &owner,
        &priv_loc.id,
        ist_ms(2026, 12, 10, 10, 0),
        Some(13),
        WEEKLY_OFF_SUN,
        1,
        2,
    ))
    .expect("owner private edd");
    assert_eq!(owner_priv_edd.dispatch_day_yyyymmdd, 20_261_212);
}

#[test]
fn same_date_shop_holiday_overridden_by_half_day_and_ist_midnight_wrap() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop, None);

    let loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "BLR Override Hub".to_string(),
            dispatch_cutoff_hour_ist: Some(16),
            ..Default::default()
        },
        1_100,
    ))
    .expect("loc");

    // Shop-wide full holiday on 2026-12-15 overridden by location-specific half-day on 2026-12-15
    block_on(upsert_location_holiday(
        &store,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: None,
            holiday_date_yyyymmdd: 20_261_215,
            is_half_day: false,
            is_weekly_off: false,
            label: "Shop Full Holiday".to_string(),
            expected_version: None,
        },
        1_200,
    ))
    .expect("shop full");
    block_on(upsert_location_holiday(
        &store,
        &sink,
        &owner,
        StockLocationHolidayInput {
            stock_location_id: Some(loc.id.clone()),
            holiday_date_yyyymmdd: 20_261_215,
            is_half_day: true,
            is_weekly_off: false,
            label: "Hub Half Day Override".to_string(),
            expected_version: None,
        },
        1_300,
    ))
    .expect("loc half");

    let before_half = block_on(compute_location_promised_edd(
        &store,
        &buyer,
        &loc.id,
        ist_ms(2026, 12, 15, 12, 59),
        Some(13),
        WEEKLY_OFF_SUN,
        1,
        2,
    ))
    .expect("before half");
    assert_eq!(before_half.dispatch_day_yyyymmdd, 20_261_215);
    assert_eq!(before_half.effective_cutoff_hour_ist, 13);
    assert!(!before_half.shifted_by_cutoff_or_holiday);

    let at_half = block_on(compute_location_promised_edd(
        &store,
        &buyer,
        &loc.id,
        ist_ms(2026, 12, 15, 13, 0),
        Some(13),
        WEEKLY_OFF_SUN,
        1,
        2,
    ))
    .expect("at half");
    assert_eq!(at_half.dispatch_day_yyyymmdd, 20_261_216);
    assert_eq!(at_half.effective_cutoff_hour_ist, 13);
    assert!(at_half.shifted_by_cutoff_or_holiday);

    // 2026-12-07T18:30:00Z == 2026-12-08 00:00:00 IST (same-day dispatch before 16:00 IST on Dec 8)
    let utc_1830 = DateTime::parse_from_rfc3339("2026-12-07T18:30:00Z")
        .expect("rfc3339")
        .timestamp_millis();
    let wrap_win = block_on(compute_location_promised_edd(
        &store,
        &buyer,
        &loc.id,
        utc_1830,
        Some(13),
        WEEKLY_OFF_SUN,
        1,
        2,
    ))
    .expect("ist midnight wrap");
    assert_eq!(wrap_win.dispatch_day_yyyymmdd, 20_261_208);
    assert!(!wrap_win.shifted_by_cutoff_or_holiday);
}

#[test]
fn sla_year_bounds_consistent_for_pre_1970_and_2100_december() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let owner = owner_ctx(ShopId::new());
    let loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Boundary Hub".to_string(),
            dispatch_cutoff_hour_ist: Some(16),
            ..Default::default()
        },
        1_100,
    ))
    .expect("loc");

    let pre_1970_ms = -129_600_000_i64;
    let pure_neg = compute_promised_edd_window(pre_1970_ms, 16, &[], WEEKLY_OFF_SUN, 1, 2);
    let db_neg = block_on(compute_location_promised_edd(
        &store,
        &owner,
        &loc.id,
        pre_1970_ms,
        None,
        WEEKLY_OFF_SUN,
        1,
        2,
    ));
    assert!(matches!(
        pure_neg,
        Err(EngineError::Validation { code: "INVALID_TIMESTAMP", .. })
    ));
    assert!(matches!(
        db_neg,
        Err(EngineError::Validation { code: "INVALID_TIMESTAMP", .. })
    ));

    let post_2100_ms = ist_ms(2101, 1, 1, 10, 0);
    assert!(matches!(
        compute_promised_edd_window(post_2100_ms, 16, &[], WEEKLY_OFF_SUN, 1, 2),
        Err(EngineError::Validation { code: "INVALID_TIMESTAMP", .. })
    ));
    assert!(matches!(
        block_on(compute_location_promised_edd(
            &store,
            &owner,
            &loc.id,
            post_2100_ms,
            None,
            WEEKLY_OFF_SUN,
            1,
            2,
        )),
        Err(EngineError::Validation { code: "INVALID_TIMESTAMP", .. })
    ));

    // 2100-12-15 (placed_date + 30 days = 2101-01-14) succeeds consistently across both APIs
    let dec_2100_ms = ist_ms(2100, 12, 15, 10, 0);
    let pure_2100 =
        compute_promised_edd_window(dec_2100_ms, 16, &[], WEEKLY_OFF_SUN, 1, 2).expect("pure 2100");
    let db_2100 = block_on(compute_location_promised_edd(
        &store,
        &owner,
        &loc.id,
        dec_2100_ms,
        None,
        WEEKLY_OFF_SUN,
        1,
        2,
    ))
    .expect("db 2100");
    assert_eq!(pure_2100, db_2100);
    assert_eq!(db_2100.dispatch_day_yyyymmdd, 21_001_215);

    // 2100-12-31 post-cutoff dispatches on 2101-01-01 consistently
    let nye_2100_ms = ist_ms(2100, 12, 31, 20, 0);
    let pure_nye =
        compute_promised_edd_window(nye_2100_ms, 16, &[], WEEKLY_OFF_SUN, 1, 2).expect("pure nye");
    let db_nye = block_on(compute_location_promised_edd(
        &store,
        &owner,
        &loc.id,
        nye_2100_ms,
        None,
        WEEKLY_OFF_SUN,
        1,
        2,
    ))
    .expect("db nye");
    assert_eq!(pure_nye, db_nye);
    assert_eq!(db_nye.dispatch_day_yyyymmdd, 21_010_101);
}
