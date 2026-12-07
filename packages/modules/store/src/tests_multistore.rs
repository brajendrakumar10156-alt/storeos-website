//! Real in-memory SQLite TDD integration tests for multi-domain routing,
//! DNS verification, single-primary DB invariant, StorePolicy OCC, and batch hydration.
#![allow(clippy::expect_used)]

use crate::apply_migrations;
use crate::domain_models::{
    AddStoreDomainInput, DomainSslStatus, DomainVerificationStatus, UpdateStoreDomainRoutingInput,
    UpsertStorePolicyInput,
};
use crate::domain_service::StoreDomainService;
use crate::models::{CreateStoreInput, StoreCurrencyInput};
use crate::service::StoreService;
use crate::test_sqlite::{owner, MemSqliteStore, TestSink};
use futures::executor::block_on;
use serde_json::Map;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, LocationId, PageSize, RegionId, RequestContext,
    SalesChannelId, ShopId, SubscriptionState, UserId,
};

#[test]
fn multistore_custom_domains_dns_verify_primary_routing_and_conflict_guard() {
    let db = MemSqliteStore::new();
    block_on(apply_migrations(&db, 1_000)).expect("mig");
    let sink = TestSink::default();

    let shop_a = ShopId::new();
    let owner_a = owner(shop_a.clone());
    let sc_default = SalesChannelId::new();
    let sc_hi = SalesChannelId::new();
    let sc_us = SalesChannelId::new();
    let reg_in = RegionId::new();
    let reg_us = RegionId::new();

    block_on(StoreService::create_store(
        &db, &sink, &owner_a,
        CreateStoreInput {
            name: "Kala India".into(),
            slug: "kala-india".into(),
            primary_domain: Some("kala.in".into()),
            timezone: Some("Asia/Kolkata".into()),
            default_sales_channel_id: Some(sc_default.clone()),
            default_region_id: Some(reg_in.clone()),
            default_location_id: Some(LocationId::new()),
            supported_currencies: vec![
                StoreCurrencyInput { currency_code: "INR".into(), is_default: true },
                StoreCurrencyInput { currency_code: "USD".into(), is_default: false },
            ],
            supported_locales: vec!["en-IN".into(), "hi-IN".into(), "en-US".into()],
            metadata: Map::new(),
            ..Default::default()
        },
        1_100,
    )).expect("create store a");

    // 1. Add multiple channel-specific custom domains on Shop A.
    let d_in = block_on(StoreDomainService::add_store_domain(
        &db, &sink, &owner_a,
        AddStoreDomainInput {
            domain: "SHOP.KALA.IN:443".into(),
            sales_channel_id: Some(sc_default.clone()),
            locale_code: Some("en-in".into()),
            region_id: Some(reg_in.clone()),
            currency_code: Some("INR".into()),
            is_redirect_to_primary: false,
            ..Default::default()
        },
        1_200,
    )).expect("d_in");
    assert_eq!(d_in.domain, "shop.kala.in");
    assert_eq!(d_in.verification_status, DomainVerificationStatus::Pending);
    assert!(d_in.verification_token.starts_with("storeos-verify="));

    let d_us = block_on(StoreDomainService::add_store_domain(
        &db, &sink, &owner_a,
        AddStoreDomainInput {
            domain: "us.kala.com".into(),
            sales_channel_id: Some(sc_us.clone()),
            locale_code: Some("en-US".into()),
            region_id: Some(reg_us.clone()),
            currency_code: Some("USD".into()),
            is_redirect_to_primary: false,
            ..Default::default()
        },
        1_210,
    )).expect("d_us");

    // 2. Unverified domain CANNOT be resolved via strict verified route lookup or promoted to primary.
    let unverified_route = block_on(StoreDomainService::resolve_verified_storefront_route_by_domain(&db, "shop.kala.in"));
    assert!(matches!(unverified_route, Err(EngineError::Validation { code: "DOMAIN_NOT_VERIFIED", .. })));
    let unverified_prom = block_on(StoreDomainService::set_primary_store_domain(&db, &sink, &owner_a, &d_in.id, d_in.version, 1_220));
    assert!(matches!(unverified_prom, Err(EngineError::Validation { code: "DOMAIN_NOT_VERIFIED", .. })));

    // 3. Cross-tenant domain hijacking blocked (Shop B cannot claim shop.kala.in while active on Shop A).
    let shop_b = ShopId::new();
    let owner_b = owner(shop_b.clone());
    block_on(StoreService::create_store(
        &db, &sink, &owner_b,
        CreateStoreInput {
            name: "Other Brand".into(), slug: "other-brand".into(), primary_domain: None,
            timezone: None, default_sales_channel_id: None, default_region_id: None,
            default_location_id: None, supported_currencies: vec![], supported_locales: vec![],
            metadata: Map::new(),
            ..Default::default()
        },
        1_230,
    )).expect("create store b");
    let hijack = block_on(StoreDomainService::add_store_domain(
        &db, &sink, &owner_b,
        AddStoreDomainInput { domain: "shop.kala.in".into(), ..Default::default() },
        1_240,
    ));
    assert!(matches!(hijack, Err(EngineError::Conflict { .. })));

    // 4. DNS TXT verification: wrong token fails & sets FAILED; right TXT record verifies & unlocks primary + TLS!
    let bad_ver = block_on(StoreDomainService::verify_store_domain(
        &db, &sink, &owner_a, &d_in.id, &["wrong-txt".into()], 1_250,
    )).expect("verify call returns dto on failed check");
    assert_eq!(bad_ver.verification_status, DomainVerificationStatus::Failed);

    let ok_in = block_on(StoreDomainService::verify_store_domain(
        &db, &sink, &owner_a, &d_in.id, &[format!("  {}  ", d_in.verification_token)], 1_260,
    )).expect("verify d_in");
    assert_eq!(ok_in.verification_status, DomainVerificationStatus::Verified);
    let ok_us = block_on(StoreDomainService::verify_store_domain(
        &db, &sink, &owner_a, &d_us.id, std::slice::from_ref(&d_us.verification_token), 1_270,
    )).expect("verify d_us");
    let ssl_in = block_on(StoreDomainService::set_domain_ssl_status(
        &db, &sink, &owner_a, &d_in.id, ok_in.version, DomainSslStatus::Active, 1_275,
    )).expect("ssl active");
    assert_eq!(ssl_in.ssl_status, DomainSslStatus::Active);

    // Promote d_in -> primary, syncing stores.primary_domain = "shop.kala.in".
    let pri = block_on(StoreDomainService::set_primary_store_domain(
        &db, &sink, &owner_a, &d_in.id, ssl_in.version, 1_280,
    )).expect("promote primary");
    assert!(pri.is_primary);
    let store_a = block_on(StoreService::retrieve_store(&db, &owner_a, &shop_a)).expect("store a");
    assert_eq!(store_a.primary_domain.as_deref(), Some("shop.kala.in"));

    // Update routing on d_us -> redirect toggle & channel switch.
    let updated_us = block_on(StoreDomainService::update_store_domain_routing(
        &db, &sink, &owner_a, &d_us.id,
        UpdateStoreDomainRoutingInput {
            expected_version: ok_us.version,
            sales_channel_id: Some(Some(sc_hi.clone())),
            locale_code: Some(Some("hi-in".into())),
            region_id: None,
            currency_code: None,
            is_redirect_to_primary: Some(true),
        },
        1_290,
    )).expect("update routing");
    assert_eq!(updated_us.locale_code.as_deref(), Some("hi-IN"));
    assert!(updated_us.is_redirect_to_primary);

    let route_us = block_on(StoreDomainService::resolve_verified_storefront_route_by_domain(&db, "US.KALA.COM"))
        .expect("route us");
    assert_eq!(route_us.store.id, shop_a);
    assert_eq!(route_us.effective_sales_channel_id, Some(sc_hi));
    assert_eq!(route_us.effective_currency_code, Some(CurrencyCode::USD));
    assert_eq!(route_us.canonical_redirect_domain.as_deref(), Some("shop.kala.in"));

    // Soft-delete d_us frees us.kala.com so Shop B can now claim it!
    block_on(StoreDomainService::soft_delete_store_domain(
        &db, &sink, &owner_a, &d_us.id, updated_us.version, 1_300,
    )).expect("soft delete us");
    let reclaimed = block_on(StoreDomainService::add_store_domain(
        &db, &sink, &owner_b,
        AddStoreDomainInput { domain: "us.kala.com".into(), ..Default::default() },
        1_310,
    )).expect("shop b reclaims soft deleted domain");
    assert_eq!(reclaimed.shop_id, shop_b);
}

#[test]
fn store_policy_occ_maintenance_gate_and_full_batch_hydration() {
    let db = MemSqliteStore::new();
    block_on(apply_migrations(&db, 1_000)).expect("mig");
    let sink = TestSink::default();

    let s1 = ShopId::new();
    let s2 = ShopId::new();
    let o1 = owner(s1.clone());
    let o2 = owner(s2.clone());

    block_on(StoreService::create_store(&db, &sink, &o1, CreateStoreInput {
        name: "One".into(), slug: "one".into(), primary_domain: Some("one.example.in".into()),
        timezone: None, default_sales_channel_id: None, default_region_id: None,
        default_location_id: None, supported_currencies: vec![], supported_locales: vec![], metadata: Map::new(),
        ..Default::default()
    }, 1_000)).expect("s1");
    block_on(StoreService::create_store(&db, &sink, &o2, CreateStoreInput {
        name: "Two".into(), slug: "two".into(), primary_domain: Some("two.example.in".into()),
        timezone: None, default_sales_channel_id: None, default_region_id: None,
        default_location_id: None, supported_currencies: vec![], supported_locales: vec![], metadata: Map::new(),
        ..Default::default()
    }, 1_001)).expect("s2");

    // Validation bounds on policy.
    let bad_pw = block_on(StoreDomainService::upsert_store_policy(
        &db, &sink, &o1,
        UpsertStorePolicyInput { min_password_length: Some(5), ..Default::default() },
        1_100,
    ));
    assert!(matches!(bad_pw, Err(EngineError::Validation { code: "INVALID_POLICY_VALUE", .. })));

    let p1 = block_on(StoreDomainService::upsert_store_policy(
        &db, &sink, &o1,
        UpsertStorePolicyInput {
            expected_version: None,
            is_maintenance_mode: Some(true),
            maintenance_message: Some(Some("Upgrading catalog".into())),
            allow_guest_checkout: Some(false),
            order_number_prefix: Some("KALA-".into()),
            checkout_reservation_ttl_secs: Some(600),
            ..Default::default()
        },
        1_110,
    )).expect("policy create");
    assert_eq!(p1.version, 1);
    assert!(p1.is_maintenance_mode);

    // Stale OCC conflict rejected.
    let stale = block_on(StoreDomainService::upsert_store_policy(
        &db, &sink, &o1,
        UpsertStorePolicyInput { expected_version: Some(99), allow_guest_checkout: Some(true), ..Default::default() },
        1_120,
    ));
    assert!(matches!(stale, Err(EngineError::Conflict { .. })));

    // Legacy primary_domain route resolves maintenance policy cleanly.
    let legacy_route = block_on(StoreDomainService::resolve_storefront_route_by_domain(&db, "one.example.in"))
        .expect("legacy route");
    assert_eq!(legacy_route.store.id, s1);
    assert!(legacy_route.policy.is_maintenance_mode);
    assert_eq!(legacy_route.policy.order_number_prefix, "KALA-");
    assert!(legacy_route.matched_domain.is_none());

    // Batch hydration full stores across both shops (zero N+1).
    let page = block_on(StoreDomainService::list_stores_full(&db, &o1, None, PageSize::DEFAULT, 0, false));
    assert!(matches!(page, Err(EngineError::Forbidden { .. })), "tenant cannot list all shops without platform admin");

    let admin = RequestContext::try_new(
        s1.clone(),
        Actor::PlatformAdmin { user_id: UserId::new() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    ).expect("plat");
    let full_page = block_on(StoreDomainService::list_stores_full(&db, &admin, None, PageSize::DEFAULT, 0, false))
        .expect("list_stores_full");
    assert_eq!(full_page.items.len(), 2);
    assert_eq!(full_page.count, 2);
    let item1 = full_page.items.iter().find(|x| x.store.id == s1).expect("s1");
    assert!(item1.policy.is_maintenance_mode);
}
