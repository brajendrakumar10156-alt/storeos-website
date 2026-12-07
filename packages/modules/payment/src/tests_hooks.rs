//! Focused tests for `PaymentModuleService::attach_order_to_collection` Option A hook (`storeos-payment`).
#![allow(clippy::expect_used)]

use crate::models::{CollectionStatus, CreatePaymentCollectionInput, PaymentCollectionDto};
use crate::service::PaymentModuleService;
use futures::executor::block_on;
use serde_json::{json, Map, Value};
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, OrderId, Paise, PaymentCollectionId, RequestContext,
    RiderId, ShopId, SubscriptionState,
};
use storeos_mod_common::testing::{test_owner_ctx, StubSqlStore};

fn col_row(col: &PaymentCollectionDto) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(col.id));
    m.insert("shop_id".to_string(), json!(col.shop_id));
    m.insert(
        "order_id".to_string(),
        col.order_id.as_ref().map(|o| json!(o)).unwrap_or(Value::Null),
    );
    m.insert("region_id".to_string(), Value::Null);
    m.insert("currency_code".to_string(), json!(col.currency_code.as_str()));
    m.insert("amount_minor".to_string(), json!(col.amount_minor.0));
    m.insert("authorized_minor".to_string(), json!(col.authorized_minor.0));
    m.insert("captured_minor".to_string(), json!(col.captured_minor.0));
    m.insert("refunded_minor".to_string(), json!(col.refunded_minor.0));
    m.insert("status".to_string(), json!(col.status.as_str()));
    m.insert("metadata_json".to_string(), json!("{}"));
    m.insert("version".to_string(), json!(col.version));
    m.insert("created_at_ms".to_string(), json!(col.created_at_ms));
    m.insert("updated_at_ms".to_string(), json!(col.updated_at_ms));
    m
}

#[test]
fn tdd_attach_order_to_collection_binds_id_and_blocks_cross_order_hijack() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    let col_id = PaymentCollectionId::new();
    let order_1 = OrderId::new();
    let order_2 = OrderId::new();

    let unbound = PaymentCollectionDto {
        id: col_id.clone(),
        shop_id: shop.clone(),
        order_id: None,
        region_id: None,
        currency_code: CurrencyCode::INR,
        amount_minor: Paise(100_000),
        authorized_minor: Paise(0),
        captured_minor: Paise(100_000),
        refunded_minor: Paise(0),
        status: CollectionStatus::Captured,
        metadata: Map::new(),
        version: 1,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        completed_at_ms: Some(1_000),
        deleted_at_ms: None,
    };
    let mut bound = unbound.clone();
    bound.order_id = Some(order_1.clone());
    bound.version = 2;

    store.push_query_one(Some(col_row(&unbound)));
    store.push_query_one(Some(col_row(&bound)));

    let attached = block_on(PaymentModuleService::attach_order_to_collection(
        &store, &sink, &ctx, &col_id, 1, &order_1, 2_000,
    ))
    .expect("attach order_1");
    assert_eq!(attached.order_id, Some(order_1));
    assert_eq!(attached.version, 2);

    // Attempting to attach a different OrderId must fail with Conflict
    store.push_query_one(Some(col_row(&bound)));
    let hijack = block_on(PaymentModuleService::attach_order_to_collection(
        &store, &sink, &ctx, &col_id, 2, &order_2, 2_100,
    ));
    assert!(matches!(hijack, Err(EngineError::Conflict { .. })));

    // Actor::Rider audit label + fail-closed rejection on payment collection creation
    let rider_id = RiderId::new();
    let rider_actor = Actor::Rider {
        rider_id: rider_id.clone(),
        shop_id: shop.clone(),
        user_id: None,
        permissions: vec!["payment_collection:create".to_string()],
    };
    assert_eq!(
        crate::service::actor_label(&rider_actor),
        Some(format!("rider:{rider_id}"))
    );
    let rider_ctx = RequestContext::try_new(
        shop,
        rider_actor,
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("rider ctx");
    let rider_col = block_on(PaymentModuleService::create_payment_collection(
        &store,
        &sink,
        &rider_ctx,
        CreatePaymentCollectionInput {
            order_id: None,
            region_id: None,
            currency_code: CurrencyCode::INR,
            amount_minor: Paise(10_000),
            metadata: Map::new(),
        },
        2_200,
    ));
    assert!(matches!(rider_col, Err(EngineError::Forbidden { .. })));
}
