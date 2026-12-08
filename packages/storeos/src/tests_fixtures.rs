#![allow(clippy::expect_used)]

use crate::gateway::edge_guard::GatewayService;
use crate::state::AppState;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use serde_json::{Map, Value};
use std::collections::HashSet;
#[cfg(feature = "surface-billing-ops")]
use std::collections::BTreeMap;
use storeos_api_key::{ApiKeyService, ApiKeyType, CreateApiKeyInput};
use storeos_auth::{sign_hs256_jwt, AuthJwtClaims};
use storeos_cart::inputs::{
    AddCartLineInput, AddShippingMethodInput, CreateCartInput, UpsertCartAddressInput,
};
use storeos_cart::models::CartLineKind;
use storeos_cart::CartModuleService;
use storeos_inventory::{CreateInventoryItemInput, CreateInventoryLevelInput, InventoryService};
use storeos_kernel::types::{
    Actor, CartId, CurrencyCode, EngineError, InventoryItemId, LocationId, RegionId,
    RequestContext, RoleId, ShopId, SubscriptionState, UserId,
};
#[cfg(feature = "surface-billing-ops")]
use storeos_kernel::types::{Paise, SecretString};
#[cfg(feature = "surface-billing-ops")]
use storeos_mod_common::BillingInterval;
use storeos_order::{inputs::UpdateStoreOrderPolicyInput, OrderModuleService};
#[cfg(feature = "surface-billing-ops")]
use storeos_platform_billing::{
    CreatePlatformPlanInput, PlatformBillingService, PlatformCryptoKeys, PlatformFeeMode,
    StartTenantSubscriptionInput,
};
use storeos_stock_location::{CreateStockLocationInput, StockLocationService};
use storeos_store::{CreateStoreInput, StoreCurrencyInput, StoreService};
use tower_service::Service;

pub fn json_str<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
}

pub async fn call_json(
    router: &mut GatewayService<Router>,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "demo-merchant.example.com");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req_body = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&v).expect("json"))
    } else {
        Body::empty()
    };
    let resp = router.call(b.body(req_body).expect("req")).await.expect("call");
    let st = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("resp bytes");
    let val = if bytes.is_empty() {
        Value::Null
    } else if bytes.starts_with(b"{") || bytes.starts_with(b"[") {
        serde_json::from_slice(&bytes).expect("resp json")
    } else {
        serde_json::json!({ "_status": st.as_u16(), "_raw": String::from_utf8_lossy(&bytes).into_owned() })
    };
    (st, val)
}

pub fn mint_test_jwt(
    state: &AppState, actor_type: &str, actor_id: &str,
    entity_id: Option<&str>, shop_id: Option<&ShopId>, now_ms: i64,
) -> String {
    let iat = now_ms.div_euclid(1_000);
    let claims = AuthJwtClaims {
        actor_id: actor_id.to_string(), actor_type: actor_type.to_string(),
        auth_identity_id: storeos_kernel::types::AuthIdentityId::new(),
        auth_provider: Some("emailpass".into()), shop_id: shop_id.cloned(),
        token_version: 1, mfa_enabled: false, mfa_challenge_completed_at: None,
        app_metadata: Map::new(), user_metadata: Map::new(),
        purpose: None, jti: None, entity_id: entity_id.map(ToString::to_string),
        iat, exp: iat + 3_600,
    };
    sign_hs256_jwt(&claims, state.jwt_secret()).expect("jwt").expose_secret().to_string()
}

#[cfg(feature = "surface-billing-ops")]
pub fn test_platform_keys() -> PlatformCryptoKeys {
    PlatformCryptoKeys {
        master_seal_key: SecretString::new("platform_master_seal_key_32bytes!"),
        hmac_index_key: SecretString::new("platform_hmac_index_key_32bytes!!"),
    }
}

pub async fn seed_store_and_keys(state: &AppState, now: i64) -> (ShopId, String, String, UserId) {
    state
        .try_run_local(move |env| {
            Box::pin(async move {
                let shop = ShopId::new();
                let owner_uid = UserId::new();
                let owner_ctx = RequestContext::try_new(
                    shop.clone(),
                    Actor::MerchantMember {
                        user_id: owner_uid.clone(),
                        shop_id: shop.clone(),
                        role_id: RoleId::new(),
                        is_owner: true,
                        permissions: vec![],
                    },
                    CurrencyCode::INR,
                    SubscriptionState::Active,
                )?;
                StoreService::create_store(
                    env.store(), &env.event_sink, &owner_ctx,
                    CreateStoreInput {
                        name: "Test Store".into(),
                        slug: format!("s-{}", shop.as_str().to_ascii_lowercase()),
                        primary_domain: Some("demo-merchant.example.com".into()),
                        timezone: Some("Asia/Kolkata".into()),
                        supported_currencies: vec![StoreCurrencyInput {
                            currency_code: "INR".into(), is_default: true,
                        }],
                        ..Default::default()
                    },
                    now,
                )
                .await?;
                let pk = ApiKeyService::create_api_key(
                    env.store(), &env.event_sink, &owner_ctx,
                    CreateApiKeyInput {
                        title: "Storefront Key".into(), key_type: ApiKeyType::Publishable,
                        created_by: owner_uid.to_string(), is_live: Some(false),
                        allowed_origins: vec!["https://demo-merchant.example.com".into()],
                        allowed_domain_ids: vec![], sales_channel_ids: vec![], metadata: Map::new(),
                    },
                    now,
                )
                .await?;
                let sk = ApiKeyService::create_api_key(
                    env.store(), &env.event_sink, &owner_ctx,
                    CreateApiKeyInput {
                        title: "Admin Secret Key".into(), key_type: ApiKeyType::Secret,
                        created_by: owner_uid.to_string(), is_live: Some(false),
                        allowed_origins: vec!["https://demo-merchant.example.com".into()],
                        allowed_domain_ids: vec![], sales_channel_ids: vec![], metadata: Map::new(),
                    },
                    now,
                )
                .await?;
                Ok::<_, EngineError>((
                    shop,
                    pk.raw_token.expose_secret().to_string(),
                    sk.raw_token.expose_secret().to_string(),
                    owner_uid,
                ))
            })
        })
        .await
        .expect("run local")
        .expect("seed store")
}

pub async fn setup_cart_and_stock(
    state: &AppState,
    shop: &ShopId,
    now: i64,
    with_billing_plan: bool,
) -> (CartId, InventoryItemId, LocationId) {
    let shop_c = shop.clone();
    state
        .try_run_local(move |env| {
            Box::pin(async move {
                let owner_ctx = RequestContext::try_new(
                    shop_c.clone(),
                    Actor::MerchantMember {
                        user_id: UserId::new(),
                        shop_id: shop_c.clone(),
                        role_id: RoleId::new(),
                        is_owner: true,
                        permissions: vec![],
                    },
                    CurrencyCode::INR,
                    SubscriptionState::Active,
                )?;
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
                        name: "Mumbai Hub".into(),
                        origin_state_code: Some("27".into()),
                        priority_rank: Some(1),
                        ..Default::default()
                    },
                    now,
                )
                .await?;
                let items = InventoryService::create_inventory_items(
                    env.store(),
                    &env.event_sink,
                    &owner_ctx,
                    vec![CreateInventoryItemInput {
                        sku: "KURTA-RED-M".into(),
                        title: Some("Cotton Kurta".into()),
                        requires_shipping: Some(true),
                        weight_grams: 350,
                        ..Default::default()
                    }],
                    now,
                )
                .await?;
                let inv_item = items.first().expect("item").id.clone();
                InventoryService::create_inventory_levels(
                    env.store(),
                    &env.event_sink,
                    &owner_ctx,
                    vec![CreateInventoryLevelInput {
                        inventory_item_id: inv_item.clone(),
                        location_id: loc.id.clone(),
                        stocked_quantity: 10,
                        incoming_quantity: 0,
                        unavailable_quantity: 0,
                        allow_backorder_default: false,
                        metadata: None,
                    }],
                    now,
                )
                .await?;

                let sf_ctx = RequestContext::try_new(
                    shop_c.clone(),
                    Actor::PublishableStorefront {
                        key_id: storeos_kernel::types::PublishableKeyId::new(),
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
                        session_token: "guest_sess_123456".into(),
                        email: Some("guest@example.in".into()),
                        currency_code: CurrencyCode::INR,
                        locale: Some("en-IN".into()),
                        shipping_pincode: Some("400001".into()),
                        use_shipping_as_billing: true,
                        shipping_address: Some(UpsertCartAddressInput {
                            customer_address_id: None,
                            company: None,
                            first_name: Some("Asha".into()),
                            last_name: Some("Rao".into()),
                            address_1: Some("12 MG Road".into()),
                            address_2: None,
                            city: Some("Mumbai".into()),
                            country_code: "IN".into(),
                            province: Some("27".into()),
                            postal_code: Some("400001".into()),
                            phone: Some("+919876543210".into()),
                            metadata: Map::new(),
                        }),
                        billing_address: None,
                        free_shipping_threshold_minor: None,
                        ttl_ms: 86_400_000,
                        idempotency_key: None,
                        metadata: Map::new(),
                        items: vec![AddCartLineInput {
                            variant_id: None,
                            product_id: None,
                            seller_id: None,
                            shipping_profile_id: None,
                            parent_line_item_id: None,
                            line_kind: CartLineKind::Product,
                            title: "Cotton Kurta".into(),
                            subtitle: None,
                            thumbnail: None,
                            product_title: None,
                            product_handle: None,
                            product_type: None,
                            product_collection: None,
                            variant_sku: Some("KURTA-RED-M".into()),
                            variant_barcode: None,
                            variant_title: Some("M".into()),
                            variant_option_values: Map::new(),
                            hsn_code: Some("6206".into()),
                            quantity: 2,
                            min_purchase: 1,
                            max_purchase: Some(10),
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
                        seller_id: None, shipping_option_id: None, shipping_profile_id: None,
                        collection_point_id: None, external_shipping_method_id: None,
                        name: "Standard Delivery".into(), description: None,
                        amount_minor: 0, is_tax_inclusive: true,
                        data: Map::new(), metadata: Map::new(),
                    },
                    Some("guest_sess_123456"),
                    now,
                )
                .await?;

                #[cfg(feature = "surface-billing-ops")]
                if with_billing_plan {
                    let plat_ctx = RequestContext::try_new(
                        shop_c.clone(),
                        Actor::PlatformAdmin { user_id: UserId::new() },
                        CurrencyCode::INR,
                        SubscriptionState::Active,
                    )?
                    .with_platform_permissions(vec![
                        "platform_plan:create".into(),
                        "platform_subscription:create".into(),
                        "platform_fee_rule:update".into(),
                    ]);
                    let _ = PlatformBillingService::create_plan(
                        env.billing(),
                        &env.event_sink,
                        &plat_ctx,
                        CreatePlatformPlanInput {
                            plan_key: "growth".into(),
                            display_name: "Growth".into(),
                            description: None,
                            sort_order: Some(1),
                            is_active: Some(true),
                            is_public: Some(true),
                            is_legacy_only: Some(false),
                            billing_interval: BillingInterval::Month,
                            interval_count: 1,
                            follow_calendar_months: false,
                            anchor_day_policy: None,
                            custom_anchor_day: None,
                            trial_days: Some(14),
                            trial_requires_mandate: false,
                            intro_price_minor: None,
                            intro_cycles: None,
                            grace_period_days: Some(3),
                            max_dunning_attempts: Some(3),
                            require_rbi_pre_debit: Some(false),
                            pre_debit_lead_hours: None,
                            auto_debit_afa_limit_minor: None,
                            default_currency: CurrencyCode::INR,
                            price_minor: Paise(100_000),
                            prices: BTreeMap::new(),
                            sac_code: None,
                            gst_rate_bps: Some(1800),
                            tax_inclusive: Some(false),
                            platform_fee_mode: Some(PlatformFeeMode::PercentBps),
                            platform_fee_bps: Some(200),
                            platform_fee_flat_minor: None,
                            platform_fee_min_minor: None,
                            platform_fee_max_minor: None,
                            platform_fee_tiers: vec![],
                            max_staff: None, max_products: None, max_locations: None,
                            max_custom_domains: None, max_webhooks: None,
                            b2_storage_quota_bytes: None, max_single_video_bytes: None,
                            d1_storage_quota_bytes: None, d1_monthly_writes_limit: None,
                            ai_monthly_builds_limit: None, ai_monthly_tokens_limit: None,
                            api_rpm_limit: None, api_monthly_requests_limit: None,
                            emails_monthly_limit: None, feature_flags: BTreeMap::new(),
                            custom_quotas: BTreeMap::new(), overage_rates: BTreeMap::new(),
                            metadata: Map::new(),
                        },
                        now,
                    )
                    .await?;
                    let keys = test_platform_keys();
                    let _ = PlatformBillingService::start_tenant_subscription(
                        env.billing(), Some(env.store()), &env.event_sink, &plat_ctx, &keys,
                        StartTenantSubscriptionInput {
                            shop_id: shop_c.clone(), plan_key: "growth".into(),
                            plan_version: None, currency_code: Some(CurrencyCode::INR),
                            override_contracted_price_minor: None, is_grandfathered: None,
                            mandate_id: None, coupon_code: None, gst_treatment: None,
                            buyer_country_code: Some("IN".into()), buyer_state_code: Some("27".into()),
                            buyer_gstin: None, b2b_net_terms_days: None, timezone: None,
                            timezone_offset_secs: None, anchor_day_policy: None,
                            custom_anchor_day: None, follow_calendar_months: None,
                            domain_binding_host: None, verify_store_exists: true,
                            idempotency_key: format!("sub_{}", shop_c.as_str()), metadata: Map::new(),
                        },
                        now,
                    )
                    .await?;
                }
                #[cfg(not(feature = "surface-billing-ops"))]
                let _ = with_billing_plan;
                Ok::<_, EngineError>((cart.cart.id, inv_item, loc.id))
            })
        })
        .await
        .expect("exec")
        .expect("cart stock")
}
