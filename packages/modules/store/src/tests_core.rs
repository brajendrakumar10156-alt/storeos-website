//! Core unit tests for store currency normalization, domain validation, and OCC updates.
#![allow(clippy::expect_used)]

use crate::models::{
    normalize_and_validate_currencies, validate_store_domain, CreateStoreInput, StoreCurrencyInput,
    UpdateStoreInput,
};
use crate::service::StoreService;
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{EngineError, ShopId, SubscriptionState};
use storeos_mod_common::testing::{test_owner_ctx, StubSqlStore};

#[test]
fn enforces_single_default_currency_domain_guards_and_subscription_preserve() {
    let two_defaults = normalize_and_validate_currencies(&[
        StoreCurrencyInput { currency_code: "INR".to_string(), is_default: true },
        StoreCurrencyInput { currency_code: "USD".to_string(), is_default: true },
    ]);
    assert!(matches!(two_defaults, Err(EngineError::Validation { code: "INVALID_DEFAULT_CURRENCY", .. })));
    assert!(matches!(validate_store_domain("127.0.0.1"), Err(EngineError::Validation { code: "INVALID_CUSTOM_DOMAIN", .. })));
    assert!(matches!(validate_store_domain("api.storeos.in"), Err(EngineError::Validation { code: "RESERVED_PLATFORM_HOSTNAME", .. })));
    assert!(matches!(validate_store_domain("spoof.storeos.in"), Err(EngineError::Validation { code: "RESERVED_PLATFORM_HOSTNAME", .. })));
    assert!(matches!(validate_store_domain("tenant.workers.dev"), Err(EngineError::Validation { code: "RESERVED_PLATFORM_HOSTNAME", .. })));

    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let mut ctx = test_owner_ctx(ShopId::new());
    ctx.subscription = SubscriptionState::Trial;

    let mut row = Map::new();
    row.insert("id".to_string(), Value::String(ctx.shop_id.to_string()));
    row.insert("name".to_string(), Value::String("Demo".to_string()));
    row.insert("slug".to_string(), Value::String("demo".to_string()));
    row.insert("timezone".to_string(), Value::String("Asia/Kolkata".to_string()));
    row.insert("subscription_state".to_string(), Value::String("TRIAL".to_string()));
    row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    row.insert("version".to_string(), Value::Number(1.into()));
    row.insert("created_at_ms".to_string(), Value::Number(1000.into()));
    row.insert("updated_at_ms".to_string(), Value::Number(1000.into()));
    store.push_query_one(Some(row));
    store.push_query_all(SqlQueryResult::default());
    store.push_query_all(SqlQueryResult::default());

    let updated = block_on(StoreService::update_store(
        &store, &sink, &ctx,
        UpdateStoreInput { expected_version: 1, name: Some("Updated Demo".to_string()), ..Default::default() },
        2_000,
    ))
    .expect("update ok");
    assert_eq!(updated.subscription, SubscriptionState::Trial);

    let mut bad_meta = Map::new();
    bad_meta.insert("ifsc".to_string(), Value::String("HDFC0001234".to_string()));
    let rejected = block_on(StoreService::create_store(
        &store, &sink, &ctx,
        CreateStoreInput {
            name: "Test Shop".to_string(),
            slug: "test-shop".to_string(),
            primary_domain: Some("shop.example.in".to_string()),
            timezone: None,
            default_sales_channel_id: None,
            default_region_id: None,
            default_location_id: None,
            supported_currencies: vec![],
            supported_locales: vec!["en-in".to_string()],
            metadata: bad_meta,
            ..Default::default()
        },
        1_000,
    ));
    assert!(matches!(rejected, Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })));
}

#[test]
fn platform_sync_updates_store_or_returns_false_for_missing_and_blocks_merchant() {
    use storeos_kernel::types::{Actor, CurrencyCode, RequestContext, UserId};
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();

    let owner_ctx = test_owner_ctx(shop.clone());
    assert!(matches!(
        block_on(StoreService::sync_platform_subscription_state(
            &store,
            &sink,
            &owner_ctx,
            &shop,
            SubscriptionState::Halted,
            5_000,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    let sys_ctx = RequestContext::try_new(
        ShopId::new(),
        Actor::SystemJob {
            shop_id: None,
            job_name: "sweep".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("sys");
    store.push_batch_result(vec![SqlQueryResult { rows_affected: 1, rows: vec![] }, SqlQueryResult { rows_affected: 1, rows: vec![] }]);
    assert!(block_on(StoreService::sync_platform_subscription_state(
        &store,
        &sink,
        &sys_ctx,
        &shop,
        SubscriptionState::Halted,
        6_000,
    ))
    .expect("synced"));

    let admin_ctx = RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin {
            user_id: UserId::new(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("admin");
    store.push_batch_result(vec![SqlQueryResult { rows_affected: 0, rows: vec![] }, SqlQueryResult { rows_affected: 1, rows: vec![] }]);
    assert!(!block_on(StoreService::sync_platform_subscription_state(
        &store,
        &sink,
        &admin_ctx,
        &shop,
        SubscriptionState::Halted,
        7_000,
    ))
    .expect("missing store returns false safely"));
}
