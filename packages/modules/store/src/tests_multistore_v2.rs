//! Real SQLite TDD suite covering onboarding/provisioning, live store switcher,
//! `.storeos.in` subdomain reservation, edge bootstrap & soft-delete quarantine protection.
#![allow(clippy::expect_used)]

use crate::apply_migrations;
use crate::bootstrap_service::StorefrontBootstrapService;
use crate::domain_models::{AddStoreDomainInput, DomainKind, DomainVerificationStatus};
use crate::domain_service::StoreDomainService;
use crate::models::{CreateStoreInput, SlugAvailabilityReason, StoreVersionInput};
use crate::route_resolver::EdgeRouteResolveInput;
use crate::service::StoreService;
use crate::test_sqlite::{owner, MemSqliteStore, TestSink};
use futures::executor::block_on;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{CurrencyCode, EngineError, ShopId, UlidId, UserId};

#[test]
fn onboarding_provisioning_store_switcher_bootstrap_and_hijack_quarantine() {
    let db = MemSqliteStore::new();
    block_on(apply_migrations(&db, 1_000)).expect("migrations");
    // Provision lightweight `shop_memberships` table to verify live membership check.
    block_on(db.exec_batch_atomic(vec![SqlStmt::new(
        "CREATE TABLE IF NOT EXISTS shop_memberships (
            id TEXT PRIMARY KEY,
            shop_id TEXT NOT NULL,
            user_id TEXT NOT NULL,
            deleted_at_ms INTEGER
        )",
        Vec::new(),
    )]))
    .expect("create shop_memberships");

    let sink = TestSink::default();
    let shop_a = ShopId::new();
    let owner_a = owner(shop_a.clone());
    let member_user = UserId::new();
    let outsider_user = UserId::new();

    // 1. Slug availability checks (`invalid` / `reserved` / `normalized free`).
    let bad = block_on(StoreService::check_slug_availability(&db, "../bad")).expect("check");
    assert!(!bad.available);
    assert_eq!(bad.reason, Some(SlugAvailabilityReason::Invalid));

    let resv = block_on(StoreService::check_slug_availability(&db, "Admin")).expect("check");
    assert!(!resv.available);
    assert_eq!(resv.reason, Some(SlugAvailabilityReason::Reserved));

    let free = block_on(StoreService::check_slug_availability(&db, "My Brand!")).expect("check");
    assert!(free.available);
    assert_eq!(free.slug, "my-brand");
    assert_eq!(free.reason, None);

    // 2. Provision defaults creates company, store, verified platform subdomain, policy, brand & sequences.
    let bundle = block_on(StoreService::provision_store_defaults(
        &db,
        &sink,
        &owner_a,
        "My Brand Store",
        "my-brand",
        "My Brand Commerce Pvt Ltd",
        "MYBR",
        Some("IN"),
        Some(CurrencyCode::INR),
        2_000,
    ))
    .expect("provision defaults");
    assert_eq!(bundle.store.slug, "my-brand");
    assert_eq!(bundle.store.primary_domain.as_deref(), Some("my-brand.storeos.in"));
    assert_eq!(bundle.platform_subdomain.domain_kind, DomainKind::PlatformSubdomain);
    assert_eq!(bundle.platform_subdomain.verification_status, DomainVerificationStatus::Verified);

    let taken = block_on(StoreService::check_slug_availability(&db, "my-brand")).expect("check");
    assert!(!taken.available);
    assert_eq!(taken.reason, Some(SlugAvailabilityReason::Taken));

    // 3. Live store switcher blocks outsiders and allows active shop_memberships users.
    block_on(db.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO shop_memberships (id, shop_id, user_id, deleted_at_ms) VALUES (?, ?, ?, NULL)",
        vec![UlidId::new().into(), (&shop_a).into(), (&member_user).into()],
    )]))
    .expect("insert membership");

    let denied = block_on(StoreService::verify_member_store_switch(&db, &outsider_user, &shop_a));
    assert!(matches!(denied, Err(EngineError::Forbidden { .. })));
    let allowed = block_on(StoreService::verify_member_store_switch(&db, &member_user, &shop_a))
        .expect("member switch allowed");
    assert_eq!(allowed.slug, "my-brand");

    // 4. Platform subdomain hijack blocked (`evil.storeos.in` on `my-brand` fails).
    let spoof = block_on(StoreDomainService::add_store_domain(
        &db,
        &sink,
        &owner_a,
        AddStoreDomainInput {
            domain: "evil.storeos.in".into(),
            domain_kind: Some(DomainKind::PlatformSubdomain),
            ..Default::default()
        },
        2_100,
    ));
    assert!(matches!(
        spoof,
        Err(EngineError::Validation { code: "RESERVED_PLATFORM_DOMAIN", .. })
    ));

    // 5. Bootstrap aggregates route + public company + brand + noindex on platform subdomain.
    let boot = block_on(StorefrontBootstrapService::bootstrap_storefront(
        &db,
        EdgeRouteResolveInput {
            raw_host: "my-brand.storeos.in",
            request_path: "/catalog",
            strict_verified: true,
            require_active_ssl: true,
            now_ms: 125_000,
            ..Default::default()
        },
    ))
    .expect("bootstrap");
    assert_eq!(boot.route.store.id, shop_a);
    assert_eq!(boot.route.x_robots_tag.as_deref(), Some("noindex, nofollow"));
    assert_eq!(boot.company.expect("public company").legal_name, "My Brand Commerce Pvt Ltd");
    assert_eq!(boot.minute_cache_bucket_ms, 120_000);

    // 6. Add verified custom domain then soft-delete store -> 30-day quarantine blocks hijack by Shop B!
    let custom = block_on(StoreDomainService::add_store_domain(
        &db,
        &sink,
        &owner_a,
        AddStoreDomainInput {
            domain: "brand.example.in".into(),
            locale_code: Some("en-IN".into()),
            currency_code: Some("INR".into()),
            ..Default::default()
        },
        2_200,
    ))
    .expect("add custom domain");
    block_on(StoreDomainService::verify_store_domain(
        &db,
        &sink,
        &owner_a,
        &custom.id,
        std::slice::from_ref(&custom.verification_token),
        2_250,
    ))
    .expect("verify custom");

    let cur_store = block_on(StoreService::retrieve_store(&db, &owner_a, &shop_a)).expect("get");
    block_on(StoreService::soft_delete_store(
        &db,
        &sink,
        &owner_a,
        StoreVersionInput { expected_version: cur_store.version },
        2_300,
    ))
    .expect("soft delete store cascades 30d quarantine");

    let shop_b = ShopId::new();
    let owner_b = owner(shop_b);
    block_on(StoreService::create_store(
        &db,
        &sink,
        &owner_b,
        CreateStoreInput {
            name: "Attacker".into(),
            slug: "attacker".into(),
            primary_domain: Some("shop-b-live.example.in".into()),
            ..Default::default()
        },
        2_350,
    ))
    .expect("create shop b");
    // Cross-table primary_domain guard: Shop A cannot register Shop B's `stores.primary_domain`.
    let cross_table = block_on(StoreService::create_store(
        &db,
        &sink,
        &owner(ShopId::new()),
        CreateStoreInput {
            name: "Copycat".into(),
            slug: "copycat".into(),
            primary_domain: Some("shop-b-live.example.in".into()),
            ..Default::default()
        },
        2_380,
    ));
    assert!(matches!(cross_table, Err(EngineError::Conflict { .. })));

    let hijack = block_on(StoreDomainService::add_store_domain(
        &db,
        &sink,
        &owner_b,
        AddStoreDomainInput {
            domain: "brand.example.in".into(),
            ..Default::default()
        },
        2_400,
    ));
    assert!(matches!(hijack, Err(EngineError::Conflict { .. })));
}
