#![allow(clippy::expect_used)]

use crate::inputs::{
    CreateCategoryInput, CreateDownloadInput, CreateProductInput, ModerateProductInput,
    ProductFilter,
};
use crate::models::ProductStatus;
use crate::service::ProductService;
use crate::tests::setup_product_store;
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, RequestContext, ShopId, SubscriptionState};
use storeos_mod_common::testing::{test_customer_ctx, test_owner_ctx};
use storeos_sales_channel::{CreateSalesChannelInput, SalesChannelKind, SalesChannelService};

#[test]
fn storefront_redacts_internal_drafts_costs_downloads_and_blocks_cross_tenant_or_xss() {
    let (store, sink, shop_a, owner_a) = setup_product_store();
    let shop_b = ShopId::new();
    let owner_b = test_owner_ctx(shop_b);
    let buyer_a = test_customer_ctx(shop_a.clone(), CustomerId::new());

    let draft_prod = block_on(ProductService::create_product(
        &store,
        &sink,
        &owner_a,
        CreateProductInput {
            title: "Seller Proposed Watch".to_string(),
            origin_country: Some("CH".to_string()),
            status: Some(ProductStatus::Proposed),
            ..Default::default()
        },
        6_000,
    ))
    .expect("proposed watch");

    let missing_reason = block_on(ProductService::moderate_or_transition_status(
        &store,
        &sink,
        &owner_a,
        &draft_prod.id,
        ModerateProductInput {
            target_status: ProductStatus::Rejected,
            reason: None,
            expected_version: Some(1),
        },
        6_100,
    ));
    assert!(matches!(
        missing_reason,
        Err(EngineError::Validation { code: "MISSING_REJECTION_REASON", .. })
    ));

    let missing_importer = block_on(ProductService::moderate_or_transition_status(
        &store,
        &sink,
        &owner_a,
        &draft_prod.id,
        ModerateProductInput {
            target_status: ProductStatus::Active,
            reason: None,
            expected_version: Some(1),
        },
        6_150,
    ));
    assert!(matches!(
        missing_importer,
        Err(EngineError::Validation { code: "MISSING_IMPORTER_FOR_ORIGIN", .. })
    ));

    let hidden_get = block_on(ProductService::retrieve_product(
        &store,
        &buyer_a,
        &draft_prod.id,
        6_200,
    ));
    assert!(matches!(hidden_get, Err(EngineError::NotFound { .. })));

    let mut cost_meta = Map::new();
    cost_meta.insert("cost_paise".to_string(), Value::Number(35_000.into()));
    cost_meta.insert("fabric".to_string(), Value::String("Silk".to_string()));
    let active_prod = block_on(ProductService::create_product(
        &store,
        &sink,
        &owner_a,
        CreateProductInput {
            title: "Banarasi Silk Dupatta".to_string(),
            status: Some(ProductStatus::Active),
            origin_country: Some("IN".to_string()),
            metadata: Some(cost_meta),
            ..Default::default()
        },
        6_300,
    ))
    .expect("active product");

    assert!(sink.events.borrow().iter().any(|e| matches!(
        &e.event,
        DomainEvent::ProductPublished { product_id, .. } if *product_id == active_prod.id
    )));

    let _dl = block_on(ProductService::register_download(
        &store,
        &sink,
        &owner_a,
        CreateDownloadInput {
            product_id: active_prod.id.clone(),
            variant_id: None,
            label: "Care Guide PDF".to_string(),
            b2_object_key: format!("shops/{}/care.pdf", shop_a.as_str()),
            max_downloads: Some(3),
        },
        6_350,
    ))
    .expect("download");

    let buyer_view = block_on(ProductService::retrieve_product(
        &store,
        &buyer_a,
        &active_prod.id,
        6_400,
    ))
    .expect("storefront reads active");
    assert!(!buyer_view.metadata.contains_key("cost_paise"));
    assert_eq!(
        buyer_view.metadata.get("fabric").and_then(Value::as_str),
        Some("Silk")
    );

    let buyer_dls = block_on(ProductService::list_downloads(
        &store,
        &buyer_a,
        &active_prod.id,
    ))
    .expect("storefront dl view");
    assert!(buyer_dls.first().expect("dl").b2_object_key.is_none());

    let internal_cat = block_on(ProductService::create_category(
        &store,
        &sink,
        &owner_a,
        CreateCategoryInput {
            name: "Deadstock Clearance Internal".to_string(),
            is_active: true,
            is_internal: true,
            ..Default::default()
        },
        6_450,
    ))
    .expect("internal cat");
    let hidden_cat = block_on(ProductService::get_category(
        &store,
        &buyer_a,
        &internal_cat.id,
    ));
    assert!(matches!(hidden_cat, Err(EngineError::NotFound { .. })));

    let cross_tenant_read = block_on(ProductService::retrieve_product(
        &store,
        &owner_b,
        &active_prod.id,
        6_500,
    ));
    assert!(matches!(cross_tenant_read, Err(EngineError::NotFound { .. })));

    let forged_ctx = RequestContext::try_new(
        shop_a.clone(),
        owner_b.actor,
        CurrencyCode::INR,
        SubscriptionState::Active,
    );
    assert!(matches!(forged_ctx, Err(EngineError::Forbidden { .. })));

    let buyer_write = block_on(ProductService::create_product(
        &store,
        &sink,
        &buyer_a,
        CreateProductInput {
            title: "Hack".to_string(),
            ..Default::default()
        },
        6_550,
    ));
    assert!(matches!(buyer_write, Err(EngineError::Forbidden { .. })));

    let bad_img = block_on(ProductService::create_product(
        &store,
        &sink,
        &owner_a,
        CreateProductInput {
            title: "XSS Thumb".to_string(),
            thumbnail: Some("javascript:alert(1)".to_string()),
            ..Default::default()
        },
        6_600,
    ));
    assert!(matches!(
        bad_img,
        Err(EngineError::Validation { code: "INVALID_THUMBNAIL_URL", .. })
    ));

    let sc = block_on(SalesChannelService::create_sales_channel(
        &store,
        &sink,
        &owner_a,
        CreateSalesChannelInput {
            name: "Web Storefront".to_string(),
            description: None,
            channel_kind: SalesChannelKind::Webshop,
            is_disabled: false,
            metadata: Map::new(),
        },
        6_700,
    ))
    .expect("sales channel");
    let unlinked = block_on(ProductService::list_and_count_products(
        &store,
        &buyer_a,
        &ProductFilter {
            sales_channel_id: Some(sc.id.clone()),
            ..Default::default()
        },
        6_750,
    ))
    .expect("channel query");
    assert_eq!(unlinked.count, 0);

    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO product_sales_channels (id, shop_id, sales_channel_id, product_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)",
        vec![
            storeos_kernel::types::UlidId::new().as_str().into(),
            (&shop_a).into(),
            (&sc.id).into(),
            (&active_prod.id).into(),
            6_800.into(),
        ],
    )]))
    .expect("link sc");
    let linked = block_on(ProductService::list_and_count_products(
        &store,
        &buyer_a,
        &ProductFilter {
            sales_channel_id: Some(sc.id),
            ..Default::default()
        },
        6_850,
    ))
    .expect("linked channel query");
    assert_eq!(linked.count, 1);
}
