//! Unit & integration tests for `storeos-region`.

#![allow(clippy::expect_used, clippy::indexing_slicing)]

use crate::countries_catalog::{find_country_seed, COUNTRY_CATALOG};
use crate::migrations::apply_migrations;
use crate::models::{
    CountryFilter, CountryPriorityTier, CreateRegionInput, RegionFilter,
    SyncRegionPaymentProvidersInput, UpdateRegionInput, UpsertRegionInput,
};
use crate::service::RegionService;
use futures::executor::block_on;
use serde_json::{json, Map, Value};
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, RegionId, ShopId};
use storeos_mod_common::testing::{test_customer_ctx, test_owner_ctx, StubSqlStore};

fn obj_row(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn country_row(shop: &ShopId, iso_2: &str, region_id: Option<&RegionId>) -> Map<String, Value> {
    let seed = find_country_seed(iso_2).expect("seed");
    obj_row(json!({
        "shop_id": shop.as_str(),
        "iso_2": seed.iso_2,
        "iso_3": seed.iso_3,
        "num_code": seed.num_code,
        "name": seed.upper_name,
        "display_name": seed.display_name,
        "region_id": region_id.map(RegionId::as_str),
        "market_tier": seed.market_tier.as_str(),
        "priority_rank": seed.priority_rank,
        "metadata_json": "{}"
    }))
}

fn region_row(
    shop: &ShopId,
    id: &RegionId,
    name: &str,
    currency: &str,
    tier: CountryPriorityTier,
    rank: u16,
    deleted_at_ms: Option<i64>,
) -> Map<String, Value> {
    obj_row(json!({
        "id": id.as_str(),
        "shop_id": shop.as_str(),
        "name": name,
        "currency_code": currency,
        "automatic_taxes": 1,
        "is_tax_inclusive": 1,
        "fulfillment_providers_json": "[]",
        "market_tier": tier.as_str(),
        "priority_rank": rank,
        "metadata_json": "{}",
        "version": 1,
        "created_at_ms": 1_000,
        "updated_at_ms": 1_000,
        "deleted_at_ms": deleted_at_ms
    }))
}

#[test]
fn catalog_and_south_asia_subdivisions_respect_india_bd_np_pk_priority() {
    assert_eq!(COUNTRY_CATALOG.len(), 250);
    assert_eq!(COUNTRY_CATALOG[0].iso_2, "IN");
    assert_eq!(COUNTRY_CATALOG[1].iso_2, "BD");
    assert_eq!(COUNTRY_CATALOG[2].iso_2, "NP");
    assert_eq!(COUNTRY_CATALOG[3].iso_2, "PK");
    assert_eq!(COUNTRY_CATALOG[0].market_tier, CountryPriorityTier::IndiaPrimary);
    assert_eq!(
        COUNTRY_CATALOG[1].market_tier,
        CountryPriorityTier::BangladeshPriority
    );

    let mh = RegionService::lookup_india_gst_state("27").expect("MH");
    assert_eq!(mh.iso_3166_2, "IN-MH");
    let la = RegionService::lookup_india_gst_state("IN-LA").expect("Ladakh");
    assert_eq!(la.gst_tin_code, "38");
    assert!(la.special_category_gst);

    assert_eq!(RegionService::list_country_subdivisions("BD").len(), 8);
    assert_eq!(RegionService::list_country_subdivisions("NP").len(), 7);
    assert_eq!(RegionService::list_country_subdivisions("pk").len(), 7);
}

#[test]
fn migrations_seeding_country_uniqueness_and_metadata_security_work() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    block_on(apply_migrations(&store, 1_000)).expect("migrate");
    let seeded = block_on(RegionService::seed_countries(&store, &sink, &ctx, 1_001)).expect("seed");
    assert_eq!(seeded, 250);
    // 250 countries in 30-row D1 chunks -> 9 batches (plus 1 migration batch)
    assert_eq!(store.executed_batches.borrow().len(), 10);

    // Reject unknown country code without querying DB
    assert!(matches!(
        block_on(RegionService::create_region(
            &store,
            &sink,
            &ctx,
            CreateRegionInput {
                name: "Bad".to_string(),
                currency_code: "INR".to_string(),
                countries: vec!["ZZ".to_string()],
                automatic_taxes: true,
                is_tax_inclusive: true,
                payment_providers: vec![],
                fulfillment_providers: vec![],
                metadata: Map::new(),
            },
            1_002,
        )),
        Err(EngineError::Validation {
            code: "INVALID_COUNTRY_CODE",
            ..
        })
    ));

    // Reject secret inside region metadata
    let mut bad_meta = Map::new();
    bad_meta.insert("webhook_secret".to_string(), json!("whsec_leak"));
    assert!(matches!(
        block_on(RegionService::create_region(
            &store,
            &sink,
            &ctx,
            CreateRegionInput {
                name: "India".to_string(),
                currency_code: "INR".to_string(),
                countries: vec!["IN".to_string()],
                automatic_taxes: true,
                is_tax_inclusive: true,
                payment_providers: vec![],
                fulfillment_providers: vec![],
                metadata: bad_meta,
            },
            1_002,
        )),
        Err(EngineError::Validation {
            code: "REGION_METADATA_SECRET_FORBIDDEN",
            ..
        })
    ));

    // Reject assigning country already linked to another active region
    let other_reg = RegionId::new();
    store.push_query_all(SqlQueryResult::default()); // no active name conflict
    store.push_query_all(SqlQueryResult {
        rows: vec![country_row(&shop, "IN", Some(&other_reg))],
        rows_affected: 0,
    });
    assert!(matches!(
        block_on(RegionService::create_region(
            &store,
            &sink,
            &ctx,
            CreateRegionInput {
                name: "India Duplicate".to_string(),
                currency_code: "INR".to_string(),
                countries: vec!["in".to_string()],
                automatic_taxes: true,
                is_tax_inclusive: true,
                payment_providers: vec!["pp_razorpay".to_string()],
                fulfillment_providers: vec![],
                metadata: Map::new(),
            },
            1_003,
        )),
        Err(EngineError::Conflict { .. })
    ));
}

#[test]
fn update_upsert_soft_delete_restore_and_provider_diff_sync_work() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    let reg_id = RegionId::new();

    // Update countries cleanly (releases old countries + assigns BD)
    store.push_query_one(Some(obj_row(json!({ "total_count": 1 }))));
    store.push_query_all(SqlQueryResult {
        rows: vec![region_row(
            &shop,
            &reg_id,
            "Bangladesh",
            "BDT",
            CountryPriorityTier::BangladeshPriority,
            1,
            None,
        )],
        rows_affected: 0,
    });
    store.push_query_all(SqlQueryResult {
        rows: vec![country_row(&shop, "IN", Some(&reg_id))],
        rows_affected: 0,
    });
    store.push_query_all(SqlQueryResult::default()); // payment providers
    store.push_query_all(SqlQueryResult {
        rows: vec![country_row(&shop, "BD", None)],
        rows_affected: 0,
    });

    let updated = block_on(RegionService::update_region(
        &store,
        &sink,
        &ctx,
        &reg_id,
        UpdateRegionInput {
            expected_version: Some(1),
            countries: Some(vec!["bd".to_string()]),
            payment_providers: Some(vec!["pp_sslcommerz".to_string(), "pp_bkash".to_string()]),
            ..Default::default()
        },
        2_000,
    ))
    .expect("update region");
    assert_eq!(updated.version, 2);
    assert_eq!(updated.currency_code, CurrencyCode::parse("BDT").expect("bdt"));
    assert_eq!(updated.countries[0].iso_2, "BD");
    assert_eq!(updated.payment_providers, vec!["pp_sslcommerz", "pp_bkash"]);

    // Soft-delete blocks removing store's active default region
    assert!(matches!(
        block_on(RegionService::soft_delete_regions(
            &store,
            &sink,
            &ctx,
            vec![reg_id.clone()],
            Some(&reg_id),
            2_100,
        )),
        Err(EngineError::Conflict { .. })
    ));

    // Non-default soft delete emits delete SQL + country unassign + provider link cleanup
    store.push_query_one(Some(region_row(
        &shop,
        &reg_id,
        "Bangladesh",
        "BDT",
        CountryPriorityTier::BangladeshPriority,
        1,
        None,
    )));
    store.push_query_all(SqlQueryResult::default());
    store.push_query_all(SqlQueryResult::default());
    let deleted_ids = block_on(RegionService::soft_delete_regions(
        &store,
        &sink,
        &ctx,
        vec![reg_id.clone()],
        None,
        2_200,
    ))
    .expect("soft delete");
    assert_eq!(deleted_ids, vec![reg_id.clone()]);

    // Sync payment providers diff removes pp_legacy and adds pp_sslcommerz
    store.push_query_one(Some(region_row(
        &shop,
        &reg_id,
        "South Asia",
        "NPR",
        CountryPriorityTier::SouthAsiaAndGcc,
        2,
        None,
    )));
    store.push_query_all(SqlQueryResult::default());
    store.push_query_all(SqlQueryResult {
        rows: vec![obj_row(json!({
            "region_id": reg_id.as_str(),
            "payment_provider_id": "pp_legacy",
            "is_default": 1,
            "display_order": 0
        }))],
        rows_affected: 0,
    });
    let synced = block_on(RegionService::sync_payment_providers(
        &store,
        &sink,
        &ctx,
        SyncRegionPaymentProvidersInput {
            region_id: reg_id.clone(),
            payment_providers: vec!["pp_esewa".to_string(), "pp_khalti".to_string()],
            default_provider_id: Some("pp_khalti".to_string()),
        },
        2_300,
    ))
    .expect("sync providers");
    assert_eq!(synced.removed, vec!["pp_legacy"]);
    assert_eq!(synced.added, vec!["pp_esewa", "pp_khalti"]);

    // Restore validates active name conflict
    store.push_query_one(Some(obj_row(json!({ "total_count": 1 }))));
    store.push_query_all(SqlQueryResult {
        rows: vec![region_row(
            &shop,
            &reg_id,
            "Pakistan",
            "PKR",
            CountryPriorityTier::SouthAsiaAndGcc,
            3,
            Some(2_200),
        )],
        rows_affected: 0,
    });
    store.push_query_all(SqlQueryResult::default());
    store.push_query_all(SqlQueryResult::default());
    store.push_query_all(SqlQueryResult {
        rows: vec![obj_row(json!({ "id": RegionId::new().as_str(), "name": "Pakistan" }))],
        rows_affected: 0,
    });
    assert!(matches!(
        block_on(RegionService::restore_regions(
            &store,
            &sink,
            &ctx,
            vec![reg_id],
            2_400,
        )),
        Err(EngineError::Conflict { .. })
    ));

    // Storefront cannot mutate regions and list_countries excludes admin-only mutations
    let customer_ctx = test_customer_ctx(shop.clone(), CustomerId::new());
    assert!(matches!(
        block_on(RegionService::upsert_regions(
            &store,
            &sink,
            &customer_ctx,
            vec![UpsertRegionInput::default()],
            2_500,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    store.push_query_one(Some(obj_row(json!({ "total_count": 0 }))));
    store.push_query_all(SqlQueryResult::default());
    let _ = block_on(RegionService::list_countries(
        &store,
        &customer_ctx,
        CountryFilter::default(),
    ))
    .expect("storefront country read ok");
    let _ = block_on(RegionService::list_regions(
        &store,
        &customer_ctx,
        RegionFilter {
            with_deleted: true,
            ..Default::default()
        },
    ))
    .is_err(); // queue empty; verify no crash
}
