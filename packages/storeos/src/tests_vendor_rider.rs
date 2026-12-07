#![allow(clippy::expect_used)]

use crate::gateway::{build_gateway_router, GatewayConfig};
use crate::routes::vendor_rider::vendor_rider_router;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use axum::http::{Method, StatusCode};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use storeos_cart::inputs::{
    AddCartLineInput, AddShippingMethodInput, CreateCartInput, UpsertCartAddressInput,
};
use storeos_cart::models::CartLineKind;
use storeos_cart::CartModuleService;
use storeos_fulfillment::models::FulfillmentWorkflowMode;
use storeos_fulfillment::models_inputs::{CreateFulfillmentInput, CreateFulfillmentItemInput};
use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, Paise, PublishableKeyId, RegionId, RequestContext, RoleId,
    SellerId, SubscriptionState, UserId,
};
use storeos_order::inputs::{PlaceOrderFromCartInput, UpdateStoreOrderPolicyInput};
use storeos_order::models::OrderPaymentMode;
use storeos_order::OrderModuleService;
use storeos_stock_location::{CreateStockLocationInput, StockLocationService};
use storeos_tracking::geo_e7::CoordE7;
use storeos_tracking::models_fleet::{DeliveryTaskKind, VehicleType};
use storeos_tracking::models_telemetry::{
    AssignTaskInput, CreateDeliveryTaskInput, CreateRiderInput, CreateVehicleInput,
};
use storeos_tracking::service_dispatch::DispatchService;
use storeos_tracking::service_fleet::FleetService;

#[test]
fn vendor_ctx_masks_cross_seller_order_with_404_and_rider_executes_cod_swap() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;

        let seller_a = SellerId::new();
        let seller_b = SellerId::new();
        let user_a = UserId::new();
        let user_b = UserId::new();
        let rider_user = UserId::new();

        let (ord_b_id, task_id, rider_id, loc_id, veh_id) = state
            .try_run_local({
                let shop_c = shop.clone();
                let sa = seller_a.clone();
                let sb = seller_b.clone();
                let ua = user_a.clone();
                let ub = user_b.clone();
                let ru = rider_user.clone();
                let owner_c = owner_uid.clone();
                move |env| {
                    Box::pin(async move {
                        let owner_ctx = RequestContext::try_new(
                            shop_c.clone(),
                            Actor::MerchantMember {
                                user_id: owner_c,
                                shop_id: shop_c.clone(),
                                role_id: RoleId::new(),
                                is_owner: true,
                                permissions: vec![],
                            },
                            CurrencyCode::INR,
                            SubscriptionState::Active,
                        )?;
                        env.store()
                            .exec_batch_atomic(vec![
                                SqlStmt::new(
                                    "INSERT INTO orchestrator_vendor_members (id, shop_id, user_id, vendor_id, member_state, created_at_ms) VALUES (?, ?, ?, ?, 'ACTIVE', ?)",
                                    vec![storeos_kernel::types::UlidId::new().to_string().into(), (&shop_c).into(), (&ua).into(), sa.as_str().into(), now.into()],
                                ),
                                SqlStmt::new(
                                    "INSERT INTO orchestrator_vendor_members (id, shop_id, user_id, vendor_id, member_state, created_at_ms) VALUES (?, ?, ?, ?, 'ACTIVE', ?)",
                                    vec![storeos_kernel::types::UlidId::new().to_string().into(), (&shop_c).into(), (&ub).into(), sb.as_str().into(), now.into()],
                                ),
                            ])
                            .await?;

                        OrderModuleService::update_store_policy(
                            env.store(),
                            &env.event_sink,
                            &owner_ctx,
                            UpdateStoreOrderPolicyInput {
                                require_login_for_checkout: Some(false),
                                ..Default::default()
                            },
                            now,
                        )
                        .await?;
                        let loc = StockLocationService::create_stock_location(
                            env.store(),
                            &env.event_sink,
                            &owner_ctx,
                            CreateStockLocationInput {
                                name: "Seller Hub".into(),
                                origin_state_code: Some("27".into()),
                                priority_rank: Some(1),
                                ..Default::default()
                            },
                            now,
                        )
                        .await?;
                        let sf_ctx = RequestContext::try_new(
                            shop_c.clone(),
                            Actor::PublishableStorefront {
                                key_id: PublishableKeyId::new(),
                                shop_id: shop_c.clone(),
                                customer_id: None,
                                sales_channel_id: None,
                                origin: "https://demo-merchant.example.com".into(),
                            },
                            CurrencyCode::INR,
                            SubscriptionState::Active,
                        )?;
                        let cart = CartModuleService::create_cart(
                            env.store(),
                            &env.event_sink,
                            &sf_ctx,
                            CreateCartInput {
                                store_id: Some(shop_c.clone()),
                                sales_channel_id: None,
                                region_id: Some(RegionId::new()),
                                customer_id: None,
                                company_id: None,
                                preferred_stock_location_id: Some(loc.id.clone()),
                                session_token: "v_sess_1".into(),
                                email: Some("cod@example.in".into()),
                                currency_code: CurrencyCode::INR,
                                locale: Some("en-IN".into()),
                                shipping_pincode: Some("400001".into()),
                                use_shipping_as_billing: true,
                                shipping_address: Some(UpsertCartAddressInput {
                                    customer_address_id: None, company: None,
                                    first_name: Some("Asha".into()), last_name: Some("Rao".into()),
                                    address_1: Some("12 MG Road".into()), address_2: None,
                                    city: Some("Mumbai".into()), country_code: "IN".into(),
                                    province: Some("27".into()), postal_code: Some("400001".into()),
                                    phone: Some("+919876543210".into()), metadata: Map::new(),
                                }),
                                billing_address: None,
                                free_shipping_threshold_minor: None,
                                ttl_ms: 86_400_000,
                                idempotency_key: None,
                                metadata: Map::new(),
                                items: vec![AddCartLineInput {
                                    variant_id: None,
                                    product_id: None,
                                    seller_id: Some(sb.clone()),
                                    shipping_profile_id: None,
                                    parent_line_item_id: None,
                                    line_kind: CartLineKind::Product,
                                    title: "Seller B Watch".into(),
                                    subtitle: None,
                                    thumbnail: None,
                                    product_title: None,
                                    product_handle: None,
                                    product_type: None,
                                    product_collection: None,
                                    variant_sku: Some("WATCH-B1".into()),
                                    variant_barcode: None,
                                    variant_title: Some("Std".into()),
                                    variant_option_values: Map::new(),
                                    hsn_code: Some("9102".into()),
                                    quantity: 1,
                                    min_purchase: 1,
                                    max_purchase: Some(5),
                                    purchase_steps: 1,
                                    db_unit_price_minor: 5_000,
                                    client_submitted_unit_price_minor: Some(5_000),
                                    compare_at_unit_price_minor: None,
                                    unit_mrp_minor: None,
                                    requires_shipping: true,
                                    is_discountable: true,
                                    is_giftcard: false,
                                    is_tax_inclusive: true,
                                    is_custom_price: false,
                                    is_custom_or_preorder: false,
                                    on_sale_excluded_from_promo: false,
                                    line_checksum_seed: None,
                                    metadata: Map::new(),
                                }],
                            },
                            &HashSet::new(),
                            now,
                        )
                        .await?;
                        let cart = CartModuleService::add_shipping_method(
                            env.store(),
                            &env.event_sink,
                            &sf_ctx,
                            &cart.cart.id,
                            AddShippingMethodInput {
                                expected_cart_version: cart.cart.version,
                                seller_id: Some(sb.clone()),
                                shipping_option_id: None, shipping_profile_id: None,
                                collection_point_id: None, external_shipping_method_id: None,
                                name: "Standard Delivery".into(), description: None,
                                amount_minor: 0, is_tax_inclusive: true,
                                data: Map::new(), metadata: Map::new(),
                            },
                            Some("v_sess_1"),
                            now,
                        )
                        .await?;
                        let grp = OrderModuleService::place_order_from_cart_occ(
                            env.store(),
                            &env.event_sink,
                            &owner_ctx,
                            PlaceOrderFromCartInput {
                                cart_id: cart.cart.id,
                                expected_cart_version: cart.cart.version,
                                payment_mode: OrderPaymentMode::Cod,
                                cod_upi_swap_token: Some("swap_tok_secure_77".into()),
                                ..Default::default()
                            },
                            Some("v_sess_1"),
                            now,
                        )
                        .await?;
                        let ord = grp.orders.first().expect("ord").order.id.clone();

                        let ful = FulfillmentLifecycleService::create_fulfillment(
                            env.store(),
                            &env.event_sink,
                            &owner_ctx,
                            CreateFulfillmentInput {
                                seller_id: Some(sb),
                                order_id: Some(ord.clone()),
                                order_group_id: Some(grp.group.id.to_string()),
                                location_id: loc.id.clone(),
                                shipping_option_id: None,
                                provider_id: "manual_default".into(),
                                workflow_mode: FulfillmentWorkflowMode::TwoStepPickShip,
                                is_return: false,
                                requires_shipping: true,
                                collectable_cod_minor: Paise(5_000),
                                cod_advance_paid_minor: Paise::ZERO,
                                value_of_goods_minor: Paise(5_000),
                                delivery_address: Default::default(),
                                delivery_otp_required: false,
                                items: vec![CreateFulfillmentItemInput {
                                    line_item_id: None,
                                    variant_id: None,
                                    inventory_item_id: None,
                                    title: "Watch".into(),
                                    sku: "WATCH-B1".into(),
                                    barcode: None,
                                    hsn_code: Some("9102".into()),
                                    quantity: 1,
                                    unit_weight_grams: 200,
                                    length_mm: 100,
                                    width_mm: 100,
                                    height_mm: 50,
                                    lot_code: None,
                                }],
                                data: json!({}),
                                metadata: json!({}),
                            },
                            now,
                        )
                        .await?;

                        let rider = FleetService::create_rider(
                            env.store(),
                            &env.event_sink,
                            &owner_ctx,
                            None,
                            CreateRiderInput {
                                user_id: ru,
                                seller_id: None,
                                display_name: "Ravi Kumar".into(),
                                phone_raw: "+919876543211".into(),
                                license_no: Some("MH01-2026".into()),
                                license_expiry_ms: Some(now + 30_000_000_000),
                            },
                            now,
                        )
                        .await?;
                        let veh = FleetService::create_vehicle(
                            env.store(),
                            &owner_ctx,
                            CreateVehicleInput {
                                registration_no: "MH01AB1234".into(),
                                vehicle_type: VehicleType::Bike,
                                max_payload_grams: 20_000,
                                max_volume_cm3: 50_000,
                                current_odometer_meters: 100,
                            },
                            now,
                        )
                        .await?;
                        let task = DispatchService::create_delivery_task(
                            env.store(),
                            &env.event_sink,
                            &owner_ctx,
                            CreateDeliveryTaskInput {
                                seller_id: None,
                                fulfillment_id: ful.id.clone(),
                                order_id: Some(ord.clone()),
                                order_group_id: Some(grp.group.id.to_string()),
                                stock_location_id: Some(loc.id.clone()),
                                task_kind: DeliveryTaskKind::ForwardDelivery,
                                pickup_coord: CoordE7::new(190_760_000, 728_777_000)?,
                                drop_coord: CoordE7::new(190_860_000, 728_877_000)?,
                                drop_pin: Some("400001".into()),
                                promised_arrival_ms: Some(now + 3_600_000),
                                weight_grams: 200,
                                collectable_cod_minor: Paise(5_000),
                                otp_raw: Some("4455".into()),
                                stops: vec![],
                            },
                            now,
                        )
                        .await?;
                        Ok::<_, EngineError>((ord, task.id, rider.id, loc.id, veh.id))
                    })
                }
            })
            .await
            .expect("exec")
            .expect("seed vendor/rider");

        let jwt_a = mint_test_jwt(&state, "user", user_a.as_str(), None, Some(&shop), now);
        let jwt_b = mint_test_jwt(&state, "user", user_b.as_str(), None, Some(&shop), now);
        let jwt_r = mint_test_jwt(&state, "rider", rider_user.as_str(), Some(rider_id.as_str()), Some(&shop), now);
        let mut router = build_gateway_router(state.clone(), vendor_rider_router(), GatewayConfig::default());

        let (st_idor, _) = call_json(
            &mut router,
            Method::GET,
            &format!("/vendor/orders/{ord_b_id}"),
            &[("authorization", &format!("Bearer {jwt_a}"))],
            None,
        )
        .await;
        assert_eq!(st_idor, StatusCode::NOT_FOUND, "Cross-seller access MUST mask as 404");

        let (st_ok_b, ord_b_body) = call_json(
            &mut router,
            Method::GET,
            &format!("/vendor/orders/{ord_b_id}"),
            &[("authorization", &format!("Bearer {jwt_b}"))],
            None,
        )
        .await;
        assert_eq!(st_ok_b, StatusCode::OK);
        let ord_ver = ord_b_body
            .get("data")
            .and_then(|d| d.get("order"))
            .and_then(|o| o.get("version"))
            .and_then(Value::as_i64)
            .expect("ver");

        let (st_shift, _) = call_json(
            &mut router,
            Method::POST,
            "/rider/shifts/start",
            &[("authorization", &format!("Bearer {jwt_r}"))],
            Some(json!({ "stock_location_id": loc_id.as_str(), "vehicle_id": veh_id.as_str() })),
        )
        .await;
        assert_eq!(st_shift, StatusCode::OK);

        state
            .try_run_local({
                let shop_c = shop.clone();
                let oc = owner_uid.clone();
                let tc = task_id.clone();
                let rc = rider_id.clone();
                let vc = veh_id.clone();
                move |env| {
                    Box::pin(async move {
                        let owner_ctx = RequestContext::try_new(
                            shop_c.clone(),
                            Actor::MerchantMember {
                                user_id: oc, shop_id: shop_c, role_id: RoleId::new(),
                                is_owner: true, permissions: vec![],
                            },
                            CurrencyCode::INR,
                            SubscriptionState::Active,
                        )?;
                        let lock_store = std::rc::Rc::new(crate::adapters::lock_store::OwnedLocalLockStore(env.clone()));
                        DispatchService::assign_task(
                            env.store(),
                            lock_store.as_ref(),
                            &env.event_sink,
                            &owner_ctx,
                            AssignTaskInput { task_id: tc, rider_id: rc, vehicle_id: Some(vc) },
                            now,
                        )
                        .await
                    })
                }
            })
            .await
            .expect("exec")
            .expect("assign");

        let (st_gps, gps_body) = call_json(
            &mut router,
            Method::POST,
            &format!("/rider/tasks/{task_id}/gps"),
            &[("authorization", &format!("Bearer {jwt_r}"))],
            Some(json!({
                "lat_e7": 190_780_000, "lng_e7": 728_790_000, "speed_cms": 450,
                "heading_deg": 90, "accuracy_m": 8, "battery_pct": 85,
                "is_mock_location": false, "seq_no": 1, "recorded_at_ms": now
            })),
        )
        .await;
        assert_eq!(st_gps, StatusCode::OK);
        assert_eq!(json_str(&gps_body, &["data", "status"]), Some("ACCEPTED"));

        let (st_swap, swap_body) = call_json(
            &mut router,
            Method::POST,
            &format!("/rider/orders/{ord_b_id}/cod-swap"),
            &[("authorization", &format!("Bearer {jwt_r}"))],
            Some(json!({
                "expected_version": ord_ver,
                "raw_swap_token": "swap_tok_secure_77",
                "payment_reference": "upi_ref_445566"
            })),
        )
        .await;
        assert_eq!(st_swap, StatusCode::OK, "swap failed: {swap_body:?}");
        assert_eq!(json_str(&swap_body, &["data", "order", "payment_mode"]), Some("PREPAID"));
    });
}
