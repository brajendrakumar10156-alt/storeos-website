//! Real SQLite TDD suite for StoreCompany, StoreBrandProfile, and StoreSequence fiscal rollover.
#![allow(clippy::expect_used)]

use crate::apply_migrations;
use crate::brand_models::{RobotsTxtMode, UpsertStoreBrandProfileInput};
use crate::brand_service::StoreBrandService;
use crate::company_models::{CreateStoreCompanyInput, UpdateStoreCompanyInput};
use crate::company_service::StoreCompanyService;
use crate::models::{CreateStoreInput, StoreVersionInput};
use crate::sequence_service::{
    FiscalResetPolicy, SequenceDocType, SequenceMode, StoreSequenceService, UpsertStoreSequenceInput,
};
use crate::service::StoreService;
use crate::test_sqlite::{owner, MemSqliteStore, TestSink};
use chrono::NaiveDate;
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, ShopId};

fn utc_ms(y: i32, m: u32, d: u32, h: u32) -> i64 {
    NaiveDate::from_ymd_opt(y, m, d)
        .expect("valid date")
        .and_hms_opt(h, 0, 0)
        .expect("valid time")
        .and_utc()
        .timestamp_millis()
}

#[test]
fn company_locks_after_posted_tx_and_blocks_active_store_delete() {
    let db = MemSqliteStore::new();
    block_on(apply_migrations(&db, 1_000)).expect("migrations");
    let sink = TestSink::default();
    let shop = ShopId::new();
    let ctx = owner(shop);

    let comp = block_on(StoreCompanyService::create_company(
        &db,
        &sink,
        &ctx,
        CreateStoreCompanyInput {
            name: "Kala Crafts Pvt Ltd".into(),
            code: "kala01".into(),
            legal_name: "Kala Heritage Crafts Private Limited".into(),
            tax_id: Some("27AABCK1234F1Z5".into()),
            country_code: Some("in".into()),
            reporting_currency: Some(CurrencyCode::INR),
            address: Map::from_iter([("city".into(), Value::String("Jaipur".into()))]),
            fiscal_year_start_month: Some(4),
            fiscal_year_start_day: Some(1),
        },
        1_100,
    ))
    .expect("create company");
    assert_eq!(comp.code, "KALA01");
    assert_eq!(comp.country_code, "IN");
    assert!(!comp.has_posted_transactions);

    // Before posted transactions: code & reporting currency CAN change.
    let updated = block_on(StoreCompanyService::update_company(
        &db,
        &sink,
        &ctx,
        &comp.id,
        UpdateStoreCompanyInput {
            expected_version: comp.version,
            code: Some("ACME".into()),
            reporting_currency: Some(CurrencyCode::USD),
            ..Default::default()
        },
        1_200,
    ))
    .expect("update before tx");
    assert_eq!(updated.code, "ACME");
    assert_eq!(updated.reporting_currency, CurrencyCode::USD);

    // Attach to an active store.
    let st = block_on(StoreService::create_store(
        &db,
        &sink,
        &ctx,
        CreateStoreInput {
            name: "Kala Store".into(),
            slug: "kala-store".into(),
            company_id: Some(comp.id.clone()),
            ..Default::default()
        },
        1_300,
    ))
    .expect("create store tied to company");
    assert_eq!(st.company_id.as_ref(), Some(&comp.id));

    // Mark posted transactions -> code & reporting_currency become IMMUTABLE.
    block_on(StoreCompanyService::mark_transactions_posted(&db, &ctx, &comp.id, 1_400))
        .expect("mark posted");
    let locked_code = block_on(StoreCompanyService::update_company(
        &db,
        &sink,
        &ctx,
        &comp.id,
        UpdateStoreCompanyInput {
            expected_version: updated.version,
            code: Some("NEWC".into()),
            ..Default::default()
        },
        1_450,
    ));
    assert!(matches!(
        locked_code,
        Err(EngineError::Validation { code: "COMPANY_LOCKED_AFTER_TRANSACTIONS", .. })
    ));
    let locked_cur = block_on(StoreCompanyService::update_company(
        &db,
        &sink,
        &ctx,
        &comp.id,
        UpdateStoreCompanyInput {
            expected_version: updated.version,
            reporting_currency: Some(CurrencyCode::INR),
            ..Default::default()
        },
        1_460,
    ));
    assert!(matches!(
        locked_cur,
        Err(EngineError::Validation { code: "COMPANY_LOCKED_AFTER_TRANSACTIONS", .. })
    ));

    // Cannot deactivate or delete while tied to active store.
    let deact_err = block_on(StoreCompanyService::update_company(
        &db,
        &sink,
        &ctx,
        &comp.id,
        UpdateStoreCompanyInput {
            expected_version: updated.version,
            is_active: Some(false),
            ..Default::default()
        },
        1_500,
    ));
    assert!(matches!(
        deact_err,
        Err(EngineError::Validation { code: "COMPANY_IN_USE_BY_ACTIVE_STORE", .. })
    ));
    let del_err = block_on(StoreCompanyService::soft_delete_company(&db, &sink, &ctx, &comp.id, 1_550));
    assert!(matches!(
        del_err,
        Err(EngineError::Validation { code: "COMPANY_IN_USE_BY_ACTIVE_STORE", .. })
    ));

    // Non-locked field (legal_name) still updates with OCC.
    let ok_legal = block_on(StoreCompanyService::update_company(
        &db,
        &sink,
        &ctx,
        &comp.id,
        UpdateStoreCompanyInput {
            expected_version: updated.version,
            legal_name: Some("Acme Global Exports LLP".into()),
            ..Default::default()
        },
        1_600,
    ))
    .expect("update legal name");
    assert_eq!(ok_legal.legal_name, "Acme Global Exports LLP");

    // Soft-delete store first -> soft-delete company now succeeds.
    block_on(StoreService::soft_delete_store(
        &db,
        &sink,
        &ctx,
        StoreVersionInput { expected_version: st.version },
        1_700,
    ))
    .expect("soft delete store");
    block_on(StoreCompanyService::soft_delete_company(&db, &sink, &ctx, &comp.id, 1_800))
        .expect("delete company after store deleted");
}

#[test]
fn brand_profile_persists_legal_gstin_robots_and_blocks_xss_urls() {
    let db = MemSqliteStore::new();
    block_on(apply_migrations(&db, 1_000)).expect("migrations");
    let sink = TestSink::default();
    let ctx = owner(ShopId::new());

    let bad_url = block_on(StoreBrandService::upsert_brand_profile(
        &db,
        &sink,
        &ctx,
        UpsertStoreBrandProfileInput {
            expected_version: 0,
            logo_url: Some("javascript:alert(1)".into()),
            ..Default::default()
        },
        1_100,
    ));
    assert!(bad_url.is_err());

    let bad_gstin = block_on(StoreBrandService::upsert_brand_profile(
        &db,
        &sink,
        &ctx,
        UpsertStoreBrandProfileInput {
            expected_version: 0,
            gstin: Some("SHORT".into()),
            ..Default::default()
        },
        1_110,
    ));
    assert!(matches!(
        bad_gstin,
        Err(EngineError::Validation { code: "INVALID_GSTIN", .. })
    ));

    let saved = block_on(StoreBrandService::upsert_brand_profile(
        &db,
        &sink,
        &ctx,
        UpsertStoreBrandProfileInput {
            expected_version: 0,
            display_name: Some("Zara Studio India".into()),
            logo_url: Some("https://cdn.example.in/logo.svg".into()),
            favicon_url: Some("/assets/favicon.ico".into()),
            legal_business_name: Some("Zara Studio India Pvt Ltd".into()),
            gstin: Some("27aaacz1234k1z2".into()),
            default_from_email: Some("care@zara-studio.in".into()),
            privacy_policy_url: Some("https://zara-studio.in/privacy".into()),
            robots_txt_mode: Some(RobotsTxtMode::Custom),
            custom_robots_txt: Some("User-agent: *\nDisallow: /checkout\n".into()),
            seo_keywords: Some(vec!["handloom".into(), "linen".into()]),
            ..Default::default()
        },
        1_200,
    ))
    .expect("upsert brand");
    assert_eq!(saved.version, 1);
    assert_eq!(saved.gstin.as_deref(), Some("27AAACZ1234K1Z2"));
    assert_eq!(saved.robots_txt_mode, RobotsTxtMode::Custom);

    let stale = block_on(StoreBrandService::upsert_brand_profile(
        &db,
        &sink,
        &ctx,
        UpsertStoreBrandProfileInput {
            expected_version: 99,
            tagline: Some("Stale".into()),
            ..Default::default()
        },
        1_250,
    ));
    assert!(matches!(stale, Err(EngineError::Conflict { .. })));

    let loaded = block_on(StoreBrandService::get_brand_profile(&db, &ctx)).expect("get brand");
    assert_eq!(loaded, saved);
}

#[test]
fn sequence_service_rolls_over_automatically_at_april_fiscal_boundary() {
    let db = MemSqliteStore::new();
    block_on(apply_migrations(&db, 1_000)).expect("migrations");
    let sink = TestSink::default();
    let ctx = owner(ShopId::new());

    let comp = block_on(StoreCompanyService::create_company(
        &db,
        &sink,
        &ctx,
        CreateStoreCompanyInput {
            name: "Acme India".into(),
            code: "ACME".into(),
            legal_name: "Acme India Pvt Ltd".into(),
            tax_id: None,
            country_code: Some("IN".into()),
            reporting_currency: Some(CurrencyCode::INR),
            address: Map::new(),
            fiscal_year_start_month: Some(4),
            fiscal_year_start_day: Some(1),
        },
        1_100,
    ))
    .expect("company");

    block_on(StoreSequenceService::upsert_sequence(
        &db,
        &sink,
        &ctx,
        UpsertStoreSequenceInput {
            company_id: Some(comp.id),
            doc_type: SequenceDocType::Invoice,
            sequence_code: "inv".into(),
            template: "INV-{ABBR}-{FY}-{YYYY}-{MM}-{SEQ}".into(),
            mode: Some(SequenceMode::GaplessLocked),
            fiscal_reset: Some(FiscalResetPolicy::FiscalYear),
            padding: Some(5),
            start_value: Some(1),
        },
        1_200,
    ))
    .expect("upsert sequence");

    let n1 = block_on(StoreSequenceService::allocate_next_number(
        &db,
        &ctx,
        SequenceDocType::Invoice,
        "INV",
        utc_ms(2026, 3, 31, 10),
    ))
    .expect("n1");
    let n2 = block_on(StoreSequenceService::allocate_next_number(
        &db,
        &ctx,
        SequenceDocType::Invoice,
        "INV",
        utc_ms(2026, 3, 31, 22),
    ))
    .expect("n2");
    let n3 = block_on(StoreSequenceService::allocate_next_number(
        &db,
        &ctx,
        SequenceDocType::Invoice,
        "INV",
        utc_ms(2026, 4, 1, 9),
    ))
    .expect("n3");

    assert_eq!(n1, "INV-ACME-25-26-2026-03-00001");
    assert_eq!(n2, "INV-ACME-25-26-2026-03-00002");
    assert_eq!(n3, "INV-ACME-26-27-2026-04-00001");
}
