//! Offline tests for D1-chunked product/location/API-key links, sealed pixels,
//! creator affiliates, live funnel anti-spoof, XML/robots feeds & domain-bound delete guards.
#![allow(clippy::expect_used)]

use crate::tests::mock_channel_row;
use crate::{
    CatalogFeedItem, ChannelAffiliateSeoService, ChannelFeedService, ChannelPixelService,
    ConfigurePixelInput, DataSharingLevel, RegisterAffiliateInput, SalesChannelLinksService,
    SalesChannelService, SyncChannelLinksInput, UpsertSeoConfigInput, VideoSitemapEntry,
};
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlQueryResult, MAX_D1_BATCH_STATEMENTS, MAX_D1_SQL_PARAMS};
use storeos_kernel::events::{MemoryEventSink, PixelStandardEvent};
use storeos_kernel::types::{
    ApiKeyId, CreatorAffiliateId, CustomerId, EngineError, Paise, ProductId, SalesChannelId,
    SecretString, ShopId,
};
use storeos_mod_common::testing::{test_customer_ctx, test_owner_ctx, StubSqlStore};

#[test]
fn chunked_links_sealed_pixels_affiliates_funnel_and_xml_feeds_work() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());
    let sc_id = SalesChannelId::new();

    // 1. Linking 50 products splits cleanly across multiple D1-bounded batches (<= 100 stmts / <= 90 params)
    store.push_query_one(Some(mock_channel_row(&sc_id, &shop, "Web", None, false, 1, None)));
    let prods: Vec<ProductId> = (0..50).map(|_| ProductId::new()).collect();
    let sync_out = block_on(SalesChannelLinksService::sync_products(
        &store,
        &sink,
        &ctx,
        &sc_id,
        SyncChannelLinksInput {
            add: prods,
            remove: vec![],
        },
        10_000,
    ))
    .expect("sync 50 prods");
    assert_eq!(sync_out.added_count, 50);
    assert!(store.executed_batches.borrow().len() >= 2);
    for batch in store.executed_batches.borrow().iter() {
        assert!(batch.len() <= MAX_D1_BATCH_STATEMENTS);
        for stmt in batch {
            assert!(stmt.params.len() <= MAX_D1_SQL_PARAMS);
        }
    }

    // 2. Publishable API key access check blocks disabled channel
    let key_id = ApiKeyId::new();
    store.push_query_one(Some(mock_channel_row(&sc_id, &shop, "Web", None, true, 1, None)));
    let dis_err = block_on(SalesChannelLinksService::assert_channel_enabled_for_publishable_key(
        &store, &ctx, &key_id, &sc_id,
    ));
    assert!(matches!(
        dis_err,
        Err(EngineError::Forbidden { operation, .. }) if operation == "channel_disabled"
    ));

    // 3. Server Pixel CAPI secret sealing (`seal_secret_v2`) + actor redaction + unseal roundtrip
    let master_key = SecretString::new("0123456789abcdef0123456789abcdef");
    store.push_query_one(Some(mock_channel_row(&sc_id, &shop, "Web", None, false, 1, None)));
    let pixel_dto = block_on(ChannelPixelService::configure_pixels(
        &store,
        &sink,
        &ctx,
        &master_key,
        ConfigurePixelInput {
            sales_channel_id: sc_id.clone(),
            meta_pixel_id: Some("1234567890".to_string()),
            meta_capi_token: Some(SecretString::new("EAA_META_SECRET_TOKEN")),
            tiktok_pixel_id: None,
            tiktok_token: None,
            ga4_measurement_id: Some("G-STOREOS01".to_string()),
            data_sharing_level: DataSharingLevel::Maximum,
        },
        11_000,
    ))
    .expect("configure pixel");
    assert!(pixel_dto.has_meta_capi_token);
    assert_eq!(pixel_dto.gateway_secret.as_deref(), Some("[CONFIGURED]"));

    let customer_ctx = test_customer_ctx(shop.clone(), CustomerId::new());
    let customer_view =
        ChannelPixelService::serialize_pixel_for_actor(&customer_ctx, &pixel_dto)
            .expect("redact pixel");
    assert!(customer_view.get("gateway_secret").is_none());

    // Extract sealed ciphertext from batch and verify unseal roundtrip
    let sealed_sql = store
        .executed_batches
        .borrow()
        .last()
        .and_then(|b| b.first())
        .and_then(|s| s.params.get(4))
        .expect("sealed token param")
        .clone();
    let sealed_str = match sealed_sql {
        storeos_kernel::db::SqlValue::Text(s) => s,
        _ => String::new(),
    };
    assert!(sealed_str.starts_with("v2:"));
    let mut unseal_row = Map::new();
    unseal_row.insert("meta_capi_token_enc".to_string(), Value::String(sealed_str));
    unseal_row.insert("tiktok_token_enc".to_string(), Value::Null);
    store.push_query_one(Some(unseal_row));
    let unsealed = block_on(ChannelPixelService::unseal_pixel_secrets(
        &store,
        &ctx,
        &master_key,
        &sc_id,
    ))
    .expect("unseal ok");
    assert_eq!(
        unsealed.meta_capi_token.expect("meta token").expose_secret(),
        "EAA_META_SECRET_TOKEN"
    );

    // 4. Affiliate registration + attribution + Live Funnel spoof defense
    let aff = block_on(ChannelAffiliateSeoService::register_creator_affiliate(
        &store,
        &sink,
        &ctx,
        RegisterAffiliateInput {
            sales_channel_id: Some(sc_id.clone()),
            ref_code: "priya_10".to_string(),
            creator_name: "Priya Sharma".to_string(),
            commission_bps: 500,
            hold_window_days: Some(14),
        },
        12_000,
    ));
    assert!(matches!(aff, Err(EngineError::NotFound { .. })));

    store.push_query_one(Some(mock_channel_row(&sc_id, &shop, "Web", None, false, 1, None)));
    let aff_ok = block_on(ChannelAffiliateSeoService::register_creator_affiliate(
        &store,
        &sink,
        &ctx,
        RegisterAffiliateInput {
            sales_channel_id: Some(sc_id.clone()),
            ref_code: "priya_10".to_string(),
            creator_name: "Priya Sharma".to_string(),
            commission_bps: 500,
            hold_window_days: Some(14),
        },
        12_000,
    ))
    .expect("affiliate ok");
    assert_eq!(aff_ok.query_link_suffix, "?ref=PRIYA-10");

    let mut aff_row = Map::new();
    aff_row.insert("id".to_string(), Value::String(CreatorAffiliateId::new().to_string()));
    aff_row.insert("commission_bps".to_string(), Value::Number(500.into()));
    aff_row.insert("attributed_paise".to_string(), Value::Number(1_000.into()));
    store.push_query_one(Some(aff_row));
    let comm = block_on(ChannelAffiliateSeoService::record_affiliate_attribution(
        &store,
        &sink,
        &ctx,
        "priya-10",
        Paise(100_000),
        13_000,
    ))
    .expect("comm ok");
    assert_eq!(comm, Paise(5_000));

    let spoof = block_on(ChannelPixelService::record_pixel_event(
        &store,
        &customer_ctx,
        &sc_id,
        &PixelStandardEvent::CheckoutCompleted {
            order_id: Default::default(),
            total_minor: Paise(999_900),
            currency: Default::default(),
            is_cod: false,
        },
        14_000,
    ));
    assert!(matches!(
        spoof,
        Err(EngineError::Forbidden { operation, .. }) if operation == "spoof_checkout_completed"
    ));

    // 5. SEO upsert & XML/GEO feeds
    let seo = block_on(ChannelAffiliateSeoService::upsert_seo_config(
        &store,
        &ctx,
        UpsertSeoConfigInput {
            gsc_txt_record: Some("google-site-verification-123".to_string()),
            indexnow_key: Some("idx_key_99".to_string()),
            llms_txt_enabled: true,
            sitemap_last_ping_ms: Some(14_500),
        },
        15_000,
    ))
    .expect("seo upsert");
    assert!(seo.llms_txt_enabled);

    let sitemap = ChannelFeedService::build_sitemap_xml(
        "shop.example.in",
        &["products/kurta", "../evil", "collections/festive"],
    )
    .expect("sitemap");
    assert!(sitemap.contains("https://shop.example.in/products/kurta"));
    assert!(!sitemap.contains("evil"));

    let llms = ChannelFeedService::build_llms_txt(
        "Desi Loom [Official]",
        "shop.example.in",
        &[("Summer Sale", "collections/summer")],
    )
    .expect("llms");
    assert!(llms.contains("# Desi Loom Official"));

    let rss = ChannelFeedService::build_merchant_catalog_xml(
        "Desi Loom",
        "shop.example.in",
        &[
            CatalogFeedItem {
                id: "sku_1".to_string(),
                title: "Silk <Kurta>".to_string(),
                description: "Handloom".to_string(),
                handle: "silk-kurta".to_string(),
                image_url: "/cdn/lib/kurta.webp".to_string(),
                video_url: None,
                price_paise: 199_900,
                currency: "INR".to_string(),
                in_stock: true,
                brand: "Desi Loom".to_string(),
            },
            CatalogFeedItem {
                id: "sku_jp".to_string(),
                title: "Tea Set".to_string(),
                description: "Ceramic".to_string(),
                handle: "tea-set".to_string(),
                image_url: "/cdn/lib/tea.webp".to_string(),
                video_url: None,
                price_paise: 3_500,
                currency: "JPY".to_string(),
                in_stock: false,
                brand: "Craft".to_string(),
            },
            CatalogFeedItem {
                id: "sku_clf".to_string(),
                title: "CLF Asset".to_string(),
                description: "Four decimals".to_string(),
                handle: "clf-asset".to_string(),
                image_url: "/cdn/lib/clf.webp".to_string(),
                video_url: None,
                price_paise: 12_345,
                currency: "CLF".to_string(),
                in_stock: true,
                brand: "Finance".to_string(),
            },
        ],
    )
    .expect("rss");
    assert!(rss.contains("<g:price>1999.00 INR</g:price>"));
    assert!(rss.contains("<g:price>3500 JPY</g:price>"));
    assert!(rss.contains("<g:price>1.2345 CLF</g:price>"));
    assert!(rss.contains("Silk &lt;Kurta&gt;"));

    let batches_before_view = store.executed_batches.borrow().len();
    block_on(ChannelPixelService::record_pixel_event(
        &store,
        &customer_ctx,
        &sc_id,
        &PixelStandardEvent::PageViewed { path: "/".to_string() },
        15_500,
    ))
    .expect("page view no d1 write");
    assert_eq!(store.executed_batches.borrow().len(), batches_before_view);

    let video_xml = ChannelFeedService::build_video_sitemap_xml(
        "shop.example.in",
        &[VideoSitemapEntry {
            page_path: "products/silk-kurta".to_string(),
            title: "Kurta Walkthrough".to_string(),
            description: "Close-up".to_string(),
            thumbnail_url: "/cdn/lib/thumb.webp".to_string(),
            content_url: "/cdn/lib/demo.mp4".to_string(),
            duration_secs: Some(45),
        }],
    )
    .expect("video xml");
    assert!(video_xml.contains("<video:duration>45</video:duration>"));

    let ro_api_ctx = storeos_kernel::types::RequestContext::try_new(
        shop.clone(),
        storeos_kernel::types::Actor::SecretApiKey {
            key_id: ApiKeyId::new(),
            shop_id: shop,
            permissions: vec!["product:read".to_string()],
        },
        storeos_kernel::types::CurrencyCode::INR,
        storeos_kernel::types::SubscriptionState::Active,
    )
    .expect("ro api ctx");
    let spoof_err = block_on(ChannelPixelService::record_pixel_event(
        &store,
        &ro_api_ctx,
        &sc_id,
        &PixelStandardEvent::CheckoutCompleted {
            order_id: storeos_kernel::types::OrderId::new(),
            total_minor: Paise(50_000),
            currency: storeos_kernel::types::CurrencyCode::INR,
            is_cod: false,
        },
        16_000,
    ));
    assert!(matches!(spoof_err, Err(EngineError::Forbidden { .. })));
}

#[test]
fn robots_txt_and_domain_bound_channel_delete_guard_work() {
    // 1. Non-canonical or private storefronts fail closed with Disallow: /
    let preview_robots = ChannelFeedService::build_robots_txt("demo.storeos.in", false, false, None)
        .expect("preview robots");
    assert_eq!(preview_robots, "User-agent: *\nDisallow: /\n");

    let private_robots = ChannelFeedService::build_robots_txt("shop.example.in", true, true, Some("Allow: /"))
        .expect("private robots");
    assert_eq!(private_robots, "User-agent: *\nDisallow: /\n");

    let canonical_robots = ChannelFeedService::build_robots_txt("shop.example.in", true, false, None)
        .expect("canonical robots");
    assert!(canonical_robots.contains("Sitemap: https://shop.example.in/sitemap.xml"));
    assert!(canonical_robots.contains("Disallow: /checkout"));

    let custom_robots = ChannelFeedService::build_robots_txt(
        "shop.example.in",
        true,
        false,
        Some("User-agent: *\nDisallow: /vip"),
    )
    .expect("custom robots");
    assert_eq!(custom_robots, "User-agent: *\nDisallow: /vip\n");

    // 2. Deleting a channel bound to `store_domains.sales_channel_id` blocks cleanly.
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop);
    let sc_id = SalesChannelId::new();
    // 1st query: find_default_channels_in_use -> empty
    store.push_query_all(SqlQueryResult::default());
    // 2nd query: table_exists(store, "store_domains") -> exists
    let mut exists_row = Map::new();
    exists_row.insert("ok".to_string(), Value::Number(1.into()));
    store.push_query_one(Some(exists_row));
    // 3rd query: store_domains bound sales_channel_id
    let mut dom_row = Map::new();
    dom_row.insert("sales_channel_id".to_string(), Value::String(sc_id.to_string()));
    store.push_query_all(SqlQueryResult { rows: vec![dom_row], rows_affected: 1 });

    let blocked = block_on(SalesChannelService::soft_delete_sales_channels(
        &store,
        &sink,
        &ctx,
        &[sc_id],
        5_000,
    ));
    assert!(matches!(
        blocked,
        Err(EngineError::Validation { code: "CANNOT_DELETE_DOMAIN_SALES_CHANNEL", .. })
    ));
}
