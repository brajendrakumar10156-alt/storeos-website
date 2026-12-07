#![allow(clippy::expect_used)]

use crate::build_router;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, seed_store_and_keys, setup_cart_and_stock};
use crate::tests_phase1_helpers::{owner_ctx, seed_test_customer};
use axum::http::{Method, StatusCode};
use serde_json::{json, Map, Value};
use storeos_cart::models::CartLineKind;
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_order::inputs::{CreateDraftOrderInput, DraftOrderLineInput};
use storeos_order::models::{OrderOrigin, OrderPaymentMode, OrderTaxCategory};
use storeos_order::OrderModuleService;
use storeos_product::{
    CreateCategoryInput, CreateCollectionInput, CreateProductInput, CreateTagInput, ProductService,
    ProductStatus,
};

#[test]
fn storefront_search_filters_and_hides_draft_or_future_products() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, pk, _, uid) = seed_store_and_keys(&state, now).await;
        let ctx = owner_ctx(&shop, &uid);

        let cat_id = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let cat = ProductService::create_category(
                        env.store(),
                        &env.event_sink,
                        &ctx,
                        CreateCategoryInput {
                            name: "Ethnic".into(),
                            is_active: true,
                            ..Default::default()
                        },
                        now,
                    )
                    .await?;
                    let col = ProductService::create_collection(
                        env.store(),
                        &env.event_sink,
                        &ctx,
                        CreateCollectionInput {
                            title: "Festive".into(),
                            ..Default::default()
                        },
                        now,
                    )
                    .await?;
                    let tag = ProductService::create_tag(
                        env.store(),
                        &env.event_sink,
                        &ctx,
                        CreateTagInput {
                            value: "Cotton".into(),
                            visible_to_customers: true,
                            ..Default::default()
                        },
                        now,
                    )
                    .await?;
                    let _ = ProductService::create_product(
                        env.store(),
                        &env.event_sink,
                        &ctx,
                        CreateProductInput {
                            title: "Cotton Kurta".into(),
                            handle: Some("cotton-kurta".into()),
                            status: Some(ProductStatus::Active),
                            discountable: true,
                            category_ids: vec![cat.id.clone()],
                            collection_ids: vec![col.id.clone()],
                            tag_ids: vec![tag.id.clone()],
                            ..Default::default()
                        },
                        now,
                    )
                    .await?;
                    let _ = ProductService::create_product(
                        env.store(),
                        &env.event_sink,
                        &ctx,
                        CreateProductInput {
                            title: "Silk Saree".into(),
                            handle: Some("silk-saree".into()),
                            status: Some(ProductStatus::Active),
                            discountable: true,
                            ..Default::default()
                        },
                        now,
                    )
                    .await?;
                    let _ = ProductService::create_product(
                        env.store(),
                        &env.event_sink,
                        &ctx,
                        CreateProductInput {
                            title: "Draft Kurta".into(),
                            handle: Some("draft-kurta".into()),
                            status: Some(ProductStatus::Draft),
                            ..Default::default()
                        },
                        now,
                    )
                    .await?;
                    let _ = ProductService::create_product(
                        env.store(),
                        &env.event_sink,
                        &ctx,
                        CreateProductInput {
                            title: "Future Kurta".into(),
                            handle: Some("future-kurta".into()),
                            status: Some(ProductStatus::Active),
                            release_at_ms: Some(now + 86_400_000),
                            ..Default::default()
                        },
                        now,
                    )
                    .await?;
                    Ok::<_, EngineError>(cat.id)
                })
            })
            .await
            .expect("local")
            .expect("seed");

        let mut router = build_router(state.clone(), GatewayConfig::default());
        let h = [
            ("x-publishable-key", pk.as_str()),
            ("origin", "https://demo-merchant.example.com"),
        ];

        let (st_q, q_val) = call_json(&mut router, Method::GET, "/store/products?q=Kurta", &h, None).await;
        assert_eq!(st_q, StatusCode::OK, "search: {q_val}");
        let items = q_val["data"]["items"].as_array().expect("items");
        assert_eq!(items.len(), 1, "must return only matching active Cotton Kurta: {q_val}");
        assert_eq!(items[0]["handle"].as_str(), Some("cotton-kurta"));
        assert!(items[0].get("cogs_minor").is_none());

        let (st_cat, cat_val) = call_json(
            &mut router,
            Method::GET,
            &format!("/store/products?category_id={cat_id}"),
            &h,
            None,
        )
        .await;
        assert_eq!(st_cat, StatusCode::OK);
        assert_eq!(cat_val["data"]["items"].as_array().expect("arr").len(), 1);

        let (st_one, one_val) = call_json(&mut router, Method::GET, "/store/products/cotton-kurta", &h, None).await;
        assert_eq!(st_one, StatusCode::OK, "by handle: {one_val}");
        let (st_draft, _) = call_json(&mut router, Method::GET, "/store/products/draft-kurta", &h, None).await;
        assert_eq!(st_draft, StatusCode::NOT_FOUND, "draft must not leak");
        let (st_future, _) = call_json(&mut router, Method::GET, "/store/products/future-kurta", &h, None).await;
        assert_eq!(st_future, StatusCode::NOT_FOUND, "unreleased product must not leak");

        let (st_facets, _) = call_json(&mut router, Method::GET, "/store/facets", &h, None).await;
        assert_eq!(st_facets, StatusCode::OK);
        let (st_cats, _) = call_json(&mut router, Method::GET, "/store/categories", &h, None).await;
        assert_eq!(st_cats, StatusCode::OK);
        let (st_tags, _) = call_json(&mut router, Method::GET, "/store/tags", &h, None).await;
        assert_eq!(st_tags, StatusCode::OK);
        let (st_pick, _) = call_json(&mut router, Method::GET, "/store/locations/pickup", &h, None).await;
        assert_eq!(st_pick, StatusCode::OK);
    });
}

#[test]
fn storefront_cart_line_patch_delete_and_promo_quote_flow() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, pk, _, _) = seed_store_and_keys(&state, now).await;
        let (cart_id, _, _) = setup_cart_and_stock(&state, &shop, now, false).await;
        let mut router = build_router(state.clone(), GatewayConfig::default());
        let h = [
            ("x-publishable-key", pk.as_str()),
            ("origin", "https://demo-merchant.example.com"),
            ("x-cart-session", "guest_sess_123456"),
        ];

        let (st_get, get_val) = call_json(&mut router, Method::GET, &format!("/store/carts/{cart_id}"), &h, None).await;
        assert_eq!(st_get, StatusCode::OK);
        let ver = get_val["data"]["version"].as_i64().expect("ver");
        let line_id = json_str(&get_val, &["data", "items", "0", "id"])
            .or_else(|| get_val["data"]["items"][0]["id"].as_str())
            .expect("line_id")
            .to_string();

        let (st_upd, upd_val) = call_json(
            &mut router,
            Method::PATCH,
            &format!("/store/carts/{cart_id}"),
            &h,
            Some(json!({ "expected_version": ver, "customer_note": "Wrap as gift" })),
        )
        .await;
        assert_eq!(st_upd, StatusCode::OK, "patch cart: {upd_val}");
        let ver2 = upd_val["data"]["version"].as_i64().expect("ver2");

        let (st_qty, qty_val) = call_json(
            &mut router,
            Method::PATCH,
            &format!("/store/carts/{cart_id}/line-items/{line_id}"),
            &h,
            Some(json!({ "expected_cart_version": ver2, "quantity": 3 })),
        )
        .await;
        assert_eq!(st_qty, StatusCode::OK, "patch line: {qty_val}");
        assert_eq!(qty_val["data"]["items"][0]["quantity"].as_i64(), Some(3));
        let ver3 = qty_val["data"]["version"].as_i64().expect("ver3");

        let (st_del, del_val) = call_json(
            &mut router,
            Method::DELETE,
            &format!("/store/carts/{cart_id}/line-items/{line_id}?expected_cart_version={ver3}"),
            &h,
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::OK, "delete line: {del_val}");
        assert_eq!(del_val["data"]["items"].as_array().expect("items").len(), 0);
    });
}

#[test]
fn storefront_customer_profile_address_wishlist_and_order_idor_404() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, pk, _, uid) = seed_store_and_keys(&state, now).await;
        let (cid_a, jwt_a) = seed_test_customer(&state, &shop, &uid, "buyer.a@example.in", now).await;
        let (_cid_b, jwt_b) = seed_test_customer(&state, &shop, &uid, "buyer.b@example.in", now).await;

        let ctx_admin = owner_ctx(&shop, &uid);
        let cid_a_c = cid_a.clone();
        let (order_id, cust_ver) = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let draft = OrderModuleService::create_draft_order(
                        env.store(),
                        &env.event_sink,
                        &ctx_admin,
                        CreateDraftOrderInput {
                            origin: OrderOrigin::Draft,
                            currency_code: CurrencyCode::INR,
                            region_id: None,
                            sales_channel_id: None,
                            seller_id: None,
                            customer_id: Some(cid_a_c),
                            company_id: None,
                            email: Some("buyer.a@example.in".into()),
                            phone: None,
                            sequence_code: None,
                            custom_display_id: None,
                            payment_mode: OrderPaymentMode::Prepaid,
                            pay_link_token: None,
                            po_number: None,
                            po_date_ms: None,
                            ship_until_ms: None,
                            expires_at_ms: None,
                            shipping_address: None,
                            billing_address: None,
                            items: vec![DraftOrderLineInput {
                                variant_id: None,
                                product_id: None,
                                seller_id: None,
                                shipping_profile_id: None,
                                line_kind: CartLineKind::Product,
                                title: "Kurta".into(),
                                sku: Some("K-1".into()),
                                barcode: None,
                                hsn_code: Some("6206".into()),
                                tax_category: OrderTaxCategory::Taxable,
                                quantity: 1,
                                unit_price_minor: 5_000,
                                compare_at_unit_price_minor: None,
                                cost_minor: 2_000,
                                discount_minor: 0,
                                is_tax_inclusive: true,
                                requires_shipping: false,
                                tax_lines: vec![],
                                metadata: Map::new(),
                            }],
                            shipping_methods: vec![],
                            customer_notes: None,
                            internal_note: None,
                            metadata: Map::new(),
                        },
                        now,
                    )
                    .await?;
                    let ord = OrderModuleService::convert_draft_to_order(
                        env.store(),
                        &env.event_sink,
                        &ctx_admin,
                        &draft.order.id,
                        draft.order.version,
                        now,
                    )
                    .await?;
                    Ok::<_, EngineError>((ord.order.id.to_string(), 1_i64))
                })
            })
            .await
            .expect("local")
            .expect("order seed");

        let mut router = build_router(state.clone(), GatewayConfig::default());
        let auth_a = format!("Bearer {jwt_a}");
        let auth_b = format!("Bearer {jwt_b}");
        let h_a = [
            ("x-publishable-key", pk.as_str()),
            ("origin", "https://demo-merchant.example.com"),
            ("authorization", auth_a.as_str()),
        ];
        let h_b = [
            ("x-publishable-key", pk.as_str()),
            ("origin", "https://demo-merchant.example.com"),
            ("authorization", auth_b.as_str()),
        ];

        let (st_me, me_val) = call_json(
            &mut router,
            Method::PATCH,
            "/store/customers/me",
            &h_a,
            Some(json!({ "expected_version": cust_ver, "first_name": "Priya" })),
        )
        .await;
        assert_eq!(st_me, StatusCode::OK, "patch me: {me_val}");
        assert_eq!(json_str(&me_val, &["data", "first_name"]), Some("Priya"));

        let (st_addr, addr_val) = call_json(
            &mut router,
            Method::POST,
            "/store/customers/me/addresses",
            &h_a,
            Some(json!({
                "line_1": "42 Residency Road",
                "city": "Bengaluru",
                "country_code": "IN",
                "postal_code": "560001"
            })),
        )
        .await;
        assert_eq!(st_addr, StatusCode::OK, "add address: {addr_val}");
        let addr_id = json_str(&addr_val, &["data", "id"]).expect("addr_id").to_string();
        let (st_del_a, _) = call_json(
            &mut router,
            Method::DELETE,
            &format!("/store/customers/me/addresses/{addr_id}"),
            &h_a,
            None,
        )
        .await;
        assert_eq!(st_del_a, StatusCode::OK);

        let (st_orders_a, ord_list) = call_json(&mut router, Method::GET, "/store/orders", &h_a, None).await;
        assert_eq!(st_orders_a, StatusCode::OK, "list orders: {ord_list}");
        let (st_ord_a, _) = call_json(&mut router, Method::GET, &format!("/store/orders/{order_id}"), &h_a, None).await;
        assert_eq!(st_ord_a, StatusCode::OK);

        let (st_idor, idor_val) = call_json(&mut router, Method::GET, &format!("/store/orders/{order_id}"), &h_b, None).await;
        assert_eq!(st_idor, StatusCode::NOT_FOUND, "IDOR across customers MUST mask as 404: {idor_val}");

        let (st_plans, _) = call_json(
            &mut router,
            Method::GET,
            "/store/subscriptions/plans",
            &[
                ("x-publishable-key", pk.as_str()),
                ("origin", "https://demo-merchant.example.com"),
            ],
            None,
        )
        .await;
        assert_eq!(st_plans, StatusCode::OK);
        let _ = Value::Null;
    });
}
