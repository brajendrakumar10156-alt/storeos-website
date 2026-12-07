//! Real SQLite (`rusqlite`) service-zone upsert, pincode/GST destination routing,
//! `is_private` + PII stripping, public Click-and-Collect filtering, & cross-tenant isolation tests.

#![allow(clippy::expect_used)]

use crate::test_sqlite::{owner_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use crate::{
    apply_migrations, ClickAndCollectMode, CreateStockLocationInput, ResolveDestinationInput,
    ServiceZoneRuleInput, StockLocationAddressInput, StockLocationFilter, StockLocationService,
};
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    Actor, CurrencyCode, CustomerId, EngineError, RequestContext, RoleId, SalesChannelId, ShopId,
    SubscriptionState, UlidId, UserId,
};

#[test]
fn service_zone_upsert_and_duplicate_prefix_guard_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop);

    let loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "BLR Hub".to_string(),
            origin_state_code: Some("29".to_string()),
            ..Default::default()
        },
        1_100,
    ))
    .expect("loc");

    let dup = block_on(StockLocationService::upsert_service_zones(
        &store,
        &sink,
        &owner,
        &loc.id,
        vec![
            ServiceZoneRuleInput { country_code: "IN".to_string(), postal_prefix: "560".to_string(), ..Default::default() },
            ServiceZoneRuleInput { country_code: "in".to_string(), postal_prefix: "560".to_string(), ..Default::default() },
        ],
        true,
        2_000,
    ));
    assert!(matches!(dup, Err(EngineError::Conflict { .. })));

    let created = block_on(StockLocationService::upsert_service_zones(
        &store,
        &sink,
        &owner,
        &loc.id,
        vec![ServiceZoneRuleInput {
            country_code: "IN".to_string(),
            postal_prefix: "560001".to_string(),
            state_code: Some("29".to_string()),
            cod_allowed: Some(true),
            zone_priority: Some(10),
            estimated_min_days: Some(1),
            estimated_max_days: Some(2),
            is_active: Some(true),
        }],
        false,
        3_000,
    ))
    .expect("zones");
    assert_eq!(created.len(), 1);
    assert_eq!(created.first().map(|z| z.postal_prefix.as_str()), Some("560001"));
}

#[test]
fn routing_intra_state_gst_and_storefront_privacy_enforced() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("ddl");
    block_on(storeos_sales_channel::apply_migrations(&store, 1_000)).expect("sc ddl");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let other_shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let customer = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let ch_id = SalesChannelId::new();

    // 1. Cross-tenant actor fails Forbidden
    let intruder = RequestContext::try_new(
        other_shop,
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: ShopId::new(),
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["*:*".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    );
    assert!(matches!(intruder, Err(EngineError::Forbidden { .. })));

    // 2. Routing ranks exact BLR prefix 560001 (intra-state GST) ahead of Mumbai '*'
    let blr = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "BLR Hub".to_string(),
            click_and_collect: Some(ClickAndCollectMode::LocalStock),
            is_default: Some(true),
            priority_rank: Some(10),
            gstin_branch: Some("29ABCDE1234F1ZW".to_string()),
            address: Some(StockLocationAddressInput {
                address_1: "Indiranagar".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("560001".to_string()),
                phone: Some("+919900001111".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_100,
    ))
    .expect("blr");

    let bom = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "BOM Hub".to_string(),
            click_and_collect: Some(ClickAndCollectMode::Disabled),
            priority_rank: Some(20),
            origin_state_code: Some("27".to_string()),
            address: Some(StockLocationAddressInput {
                address_1: "BKC".to_string(),
                country_code: "IN".to_string(),
                postal_code: Some("400001".to_string()),
                phone: Some("+919900002222".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        },
        1_200,
    ))
    .expect("bom");

    let priv_loc = block_on(StockLocationService::create_stock_location(
        &store,
        &sink,
        &owner,
        CreateStockLocationInput {
            name: "Secret Reserve".to_string(),
            is_private: Some(true),
            origin_state_code: Some("29".to_string()),
            ..Default::default()
        },
        1_300,
    ))
    .expect("priv");

    block_on(store.exec_batch_atomic(vec![
        SqlStmt::new(
            "INSERT INTO sales_channel_stock_locations (id, shop_id, sales_channel_id, stock_location_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, 1000, NULL)",
            vec![(&UlidId::new()).into(), (&shop).into(), (&ch_id).into(), (&blr.id).into()],
        ),
        SqlStmt::new(
            "INSERT INTO sales_channel_stock_locations (id, shop_id, sales_channel_id, stock_location_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, 1000, NULL)",
            vec![(&UlidId::new()).into(), (&shop).into(), (&ch_id).into(), (&bom.id).into()],
        ),
    ]))
    .expect("link channel");

    block_on(StockLocationService::upsert_service_zones(
        &store,
        &sink,
        &owner,
        &blr.id,
        vec![ServiceZoneRuleInput {
            country_code: "IN".to_string(),
            postal_prefix: "560001".to_string(),
            cod_allowed: Some(true),
            zone_priority: Some(10),
            estimated_min_days: Some(1),
            estimated_max_days: Some(2),
            ..Default::default()
        }],
        true,
        1_400,
    ))
    .expect("blr zone");

    block_on(StockLocationService::upsert_service_zones(
        &store,
        &sink,
        &owner,
        &bom.id,
        vec![ServiceZoneRuleInput {
            country_code: "IN".to_string(),
            postal_prefix: "*".to_string(),
            cod_allowed: Some(false),
            zone_priority: Some(50),
            estimated_min_days: Some(3),
            estimated_max_days: Some(6),
            ..Default::default()
        }],
        true,
        1_500,
    ))
    .expect("bom zone");

    let routed = block_on(StockLocationService::resolve_locations_for_destination(
        &store,
        &owner,
        &ResolveDestinationInput {
            sales_channel_id: Some(ch_id.clone()),
            country_code: "IN".to_string(),
            postal_code: Some("560001".to_string()),
            cod_blocked_pins: vec![],
        },
    ))
    .expect("routing");
    assert_eq!(routed.len(), 2);
    assert_eq!(routed.first().map(|r| r.matched_prefix.as_str()), Some("560001"));
    assert_eq!(routed.first().map(|r| r.is_intra_state_gst), Some(true));
    assert_eq!(routed.first().map(|r| r.cod_allowed), Some(true));
    assert_eq!(routed.get(1).map(|r| r.is_intra_state_gst), Some(false));
    assert_eq!(routed.get(1).map(|r| r.cod_allowed), Some(false));

    // 3. Storefront retrieving is_private location -> NotFound; public strips PII & metadata
    assert!(matches!(
        block_on(StockLocationService::retrieve_stock_location(&store, &customer, &priv_loc.id, true, false)),
        Err(EngineError::NotFound { .. })
    ));

    let pub_loc = block_on(StockLocationService::retrieve_stock_location(&store, &customer, &blr.id, false, true)).expect("public");
    assert!(pub_loc.gstin_branch.is_none());
    assert_eq!(pub_loc.metadata, Value::Object(Map::new()));
    assert!(pub_loc.address.as_ref().and_then(|a| a.phone.as_ref()).is_none());

    // 4. Public pickup list enforces is_private = false & ClickAndCollect != Disabled
    let pickups = block_on(StockLocationService::list_public_pickup_locations(&store, &customer, Some("IN"), Some(ch_id))).expect("pickups");
    assert_eq!(pickups.len(), 1);
    assert_eq!(pickups.first().map(|p| p.click_and_collect), Some(ClickAndCollectMode::LocalStock));
    let _ = StockLocationFilter::default();
}
