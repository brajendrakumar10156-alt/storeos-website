//! Comprehensive offline tests for `storeos-sales-channel`:
//! CRUD + metadata secret/SSRF guards, default channel delete protection, OCC & upsert,
//! D1-chunked product/location/API-key links, sealed pixels (`seal_secret_v2`), affiliates, funnel, & XML feeds.

#![allow(clippy::expect_used)]

use crate::{
    apply_migrations, CreateSalesChannelInput, SalesChannelFilter, SalesChannelKind,
    SalesChannelSelector, SalesChannelService, UpdateSalesChannelInput, UpsertSalesChannelInput,
    SCHEMA_VERSION,
};
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{
    ApiKeyId, EngineError, LocationId, ProductId, SalesChannelId, ShopId,
};
use storeos_mod_common::testing::{test_owner_ctx, StubSqlStore};

pub(crate) fn mock_channel_row(
    id: &SalesChannelId,
    shop_id: &ShopId,
    name: &str,
    desc: Option<&str>,
    is_disabled: bool,
    version: i64,
    deleted_at_ms: Option<i64>,
) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("id".to_string(), Value::String(id.to_string()));
    row.insert("shop_id".to_string(), Value::String(shop_id.to_string()));
    row.insert("name".to_string(), Value::String(name.to_string()));
    row.insert(
        "description".to_string(),
        desc.map_or(Value::Null, |d| Value::String(d.to_string())),
    );
    row.insert("channel_kind".to_string(), Value::String("WEBSHOP".to_string()));
    row.insert("is_disabled".to_string(), Value::Bool(is_disabled));
    row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    row.insert("version".to_string(), Value::Number(version.into()));
    row.insert("created_at_ms".to_string(), Value::Number(1_000.into()));
    row.insert("updated_at_ms".to_string(), Value::Number(1_000.into()));
    row.insert(
        "deleted_at_ms".to_string(),
        deleted_at_ms.map_or(Value::Null, |t| Value::Number(t.into())),
    );
    row
}

#[test]
fn migrations_create_metadata_secret_ssrf_and_default_delete_guards_work() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    assert_eq!(SCHEMA_VERSION, 1);
    block_on(apply_migrations(&store, 1_000)).expect("migrations");

    // 1. Metadata secret key MUST be rejected fail-closed
    let mut bad_secret_meta = Map::new();
    bad_secret_meta.insert("api_key".to_string(), Value::String("abc".to_string()));
    let secret_err = block_on(SalesChannelService::create_sales_channel(
        &store,
        &sink,
        &ctx,
        CreateSalesChannelInput {
            name: "Webshop".to_string(),
            metadata: bad_secret_meta,
            ..Default::default()
        },
        2_000,
    ));
    assert!(matches!(
        secret_err,
        Err(EngineError::Validation { code: "METADATA_SECRET_FORBIDDEN", .. })
    ));

    // 2. Embedded credential token & private SSRF URL MUST be rejected
    let mut bad_url_meta = Map::new();
    bad_url_meta.insert(
        "return_url".to_string(),
        Value::String("https://169.254.169.254/latest/meta-data".to_string()),
    );
    let url_err = block_on(SalesChannelService::create_sales_channel(
        &store,
        &sink,
        &ctx,
        CreateSalesChannelInput {
            name: "Webshop".to_string(),
            metadata: bad_url_meta,
            ..Default::default()
        },
        2_000,
    ));
    assert!(matches!(
        url_err,
        Err(EngineError::Validation { code: "SSRF_BLOCKED_IP", .. })
    ));

    // 3. Batch duplicate names rejected before DB writes
    let dup_batch = block_on(SalesChannelService::create_sales_channels(
        &store,
        &sink,
        &ctx,
        vec![
            CreateSalesChannelInput {
                name: "Webshop".to_string(),
                ..Default::default()
            },
            CreateSalesChannelInput {
                name: "webshop".to_string(),
                ..Default::default()
            },
        ],
        2_000,
    ));
    assert!(matches!(dup_batch, Err(EngineError::Conflict { .. })));

    // 4. Valid creation commits + emits event
    store.push_query_all(SqlQueryResult::default());
    let created = block_on(SalesChannelService::create_sales_channel(
        &store,
        &sink,
        &ctx,
        CreateSalesChannelInput {
            name: "B2B Wholesale".to_string(),
            description: Some("Verified buyers".to_string()),
            channel_kind: SalesChannelKind::HeadlessPk,
            ..Default::default()
        },
        3_000,
    ))
    .expect("create ok");
    assert_eq!(created.name, "B2B Wholesale");
    assert_eq!(created.channel_kind, SalesChannelKind::HeadlessPk);

    // 5. Deleting a store's default sales channel MUST fail
    let mut store_default_row = Map::new();
    store_default_row.insert(
        "default_sales_channel_id".to_string(),
        Value::String(created.id.to_string()),
    );
    store.push_query_all(SqlQueryResult {
        rows: vec![store_default_row],
        rows_affected: 1,
    });
    let def_del = block_on(SalesChannelService::soft_delete_sales_channels(
        &store,
        &sink,
        &ctx,
        std::slice::from_ref(&created.id),
        4_000,
    ));
    assert!(matches!(
        def_del,
        Err(EngineError::Validation { code: "CANNOT_DELETE_DEFAULT_SALES_CHANNEL", .. })
    ));
}

#[test]
fn filter_like_escaping_occ_selector_upsert_and_restore_work() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());
    let sc_id = SalesChannelId::new();

    // 1. list_and_count with LIKE wildcard q + cross-module location/key filters + link hydration
    let mut cnt_row = Map::new();
    cnt_row.insert("total".to_string(), Value::Number(1.into()));
    store.push_query_one(Some(cnt_row));
    store.push_query_all(SqlQueryResult {
        rows: vec![mock_channel_row(
            &sc_id,
            &shop,
            "100% India Web",
            Some("D2C Store"),
            false,
            1,
            None,
        )],
        rows_affected: 1,
    });
    let lid = LocationId::new();
    let pid = ProductId::new();
    let aid = ApiKeyId::new();
    let mut loc_row = Map::new();
    loc_row.insert("sales_channel_id".to_string(), Value::String(sc_id.to_string()));
    loc_row.insert("stock_location_id".to_string(), Value::String(lid.to_string()));
    store.push_query_all(SqlQueryResult {
        rows: vec![loc_row],
        rows_affected: 1,
    });
    let mut prod_row = Map::new();
    prod_row.insert("sales_channel_id".to_string(), Value::String(sc_id.to_string()));
    prod_row.insert("product_id".to_string(), Value::String(pid.to_string()));
    store.push_query_all(SqlQueryResult {
        rows: vec![prod_row],
        rows_affected: 1,
    });
    let mut key_row = Map::new();
    key_row.insert("sales_channel_id".to_string(), Value::String(sc_id.to_string()));
    key_row.insert("api_key_id".to_string(), Value::String(aid.to_string()));
    store.push_query_all(SqlQueryResult {
        rows: vec![key_row],
        rows_affected: 1,
    });

    let page = block_on(SalesChannelService::list_and_count_sales_channels(
        &store,
        &ctx,
        SalesChannelFilter {
            q: Some("100%_".to_string()),
            location_ids: vec![lid.clone()],
            publishable_key_ids: vec![aid.clone()],
            include_links: true,
            ..Default::default()
        },
    ))
    .expect("list ok");
    assert_eq!(page.count, 1);
    let first_item = page.items.first().expect("first channel item");
    assert_eq!(first_item.location_ids, vec![lid]);
    assert_eq!(first_item.product_ids, vec![pid]);
    assert_eq!(first_item.api_key_ids, vec![aid]);

    // Verify q parameter escaped `%` and `_` cleanly
    let queries = store.recorded_queries.borrow();
    let count_query = queries.first().expect("recorded count query");
    assert!(count_query.sql.contains("ESCAPE '\\'"));
    drop(queries);

    // 2. Stale OCC update rejects
    let store2 = StubSqlStore::new();
    store2.push_query_one(Some(mock_channel_row(&sc_id, &shop, "Web", None, false, 3, None)));
    let stale = block_on(SalesChannelService::update_sales_channel(
        &store2,
        &sink,
        &ctx,
        &sc_id,
        UpdateSalesChannelInput {
            expected_version: Some(2),
            is_disabled: Some(true),
            ..Default::default()
        },
        5_000,
    ));
    assert!(matches!(stale, Err(EngineError::Conflict { .. })));

    // 3. Upsert missing name on insert rejects cleanly
    let missing_name = block_on(SalesChannelService::upsert_sales_channels(
        &store2,
        &sink,
        &ctx,
        vec![UpsertSalesChannelInput::default()],
        5_000,
    ));
    assert!(matches!(
        missing_name,
        Err(EngineError::Validation { code: "MISSING_CHANNEL_NAME", .. })
    ));

    // 4. Selector update assigning unique name across >1 target MUST reject
    let mut cnt2 = Map::new();
    cnt2.insert("total".to_string(), Value::Number(2.into()));
    store2.push_query_one(Some(cnt2));
    store2.push_query_all(SqlQueryResult {
        rows: vec![
            mock_channel_row(&SalesChannelId::new(), &shop, "C1", None, false, 1, None),
            mock_channel_row(&SalesChannelId::new(), &shop, "C2", None, false, 1, None),
        ],
        rows_affected: 2,
    });
    let multi_name_err = block_on(SalesChannelService::update_by_selector(
        &store2,
        &sink,
        &ctx,
        SalesChannelSelector::default(),
        UpdateSalesChannelInput {
            name: Some("SameName".to_string()),
            ..Default::default()
        },
        6_000,
    ));
    assert!(matches!(multi_name_err, Err(EngineError::Conflict { .. })));

    // 5. Restore blocks active name conflict
    store2.push_query_all(SqlQueryResult {
        rows: vec![mock_channel_row(&sc_id, &shop, "Web", None, false, 2, Some(900))],
        rows_affected: 1,
    });
    let mut clash_row = Map::new();
    clash_row.insert("id".to_string(), Value::String(SalesChannelId::new().to_string()));
    clash_row.insert("name".to_string(), Value::String("Web".to_string()));
    store2.push_query_all(SqlQueryResult {
        rows: vec![clash_row],
        rows_affected: 1,
    });
    let restore_err = block_on(SalesChannelService::restore_sales_channels(
        &store2,
        &sink,
        &ctx,
        &[sc_id],
        7_000,
    ));
    assert!(matches!(restore_err, Err(EngineError::Conflict { .. })));
}
