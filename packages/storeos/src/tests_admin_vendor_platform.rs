#![allow(clippy::expect_used)]

use crate::gateway::{build_gateway_router, GatewayConfig};
use crate::routes::admin_core::admin_core_router;
use crate::routes::admin_ops::admin_ops_router;
use crate::routes::platform::platform_router;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use axum::http::{Method, StatusCode};
use axum::Router;
use serde_json::{json, Map};
use storeos_auth::{sign_hs256_jwt, AuthJwtClaims};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, Paise, RequestContext, RoleId, SubscriptionState, UserId,
};
use storeos_mod_common::BillingInterval;
use storeos_platform_billing::{
    CreatePlatformPlanInput, PlatformBillingService, PlatformFeeMode, PlatformLedgerStatus,
    StartTenantSubscriptionInput,
};

fn mint_platform_jwt(state: &AppState, perms: &[&str], now: i64) -> String {
    let iat = now.div_euclid(1_000);
    let mut app_meta = Map::new();
    app_meta.insert("platform_permissions".into(), json!(perms));
    let claims = AuthJwtClaims {
        actor_id: UserId::new().to_string(),
        actor_type: "platform_admin".into(),
        auth_identity_id: storeos_kernel::types::AuthIdentityId::new(),
        auth_provider: Some("emailpass".into()),
        shop_id: None,
        token_version: 1,
        mfa_enabled: false,
        mfa_challenge_completed_at: None,
        app_metadata: app_meta,
        user_metadata: Map::new(),
        purpose: None,
        jti: None,
        entity_id: None,
        iat,
        exp: iat + 3_600,
    };
    sign_hs256_jwt(&claims, state.jwt_secret()).expect("jwt").expose_secret().to_string()
}

#[test]
fn halted_merchant_blocked_on_admin_products_yet_recovers_via_self_serve_billing() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;

        let shop_c = shop.clone();
        let owner_c = owner_uid.clone();
        state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let plat_ctx = RequestContext::try_new(
                        shop_c.clone(),
                        Actor::PlatformAdmin { user_id: UserId::new() },
                        CurrencyCode::INR,
                        SubscriptionState::Active,
                    )?
                    .with_platform_permissions(vec![
                        "platform_plan:create".into(),
                        "platform_subscription:create".into(),
                    ]);
                    let _ = PlatformBillingService::create_plan(
                        env.billing(),
                        &env.event_sink,
                        &plat_ctx,
                        CreatePlatformPlanInput {
                            plan_key: "starter".into(),
                            display_name: "Starter".into(),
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
                            trial_days: Some(0),
                            trial_requires_mandate: false,
                            intro_price_minor: None,
                            intro_cycles: None,
                            grace_period_days: Some(0),
                            max_dunning_attempts: Some(1),
                            require_rbi_pre_debit: Some(false),
                            pre_debit_lead_hours: None,
                            auto_debit_afa_limit_minor: None,
                            default_currency: CurrencyCode::INR,
                            price_minor: Paise(99_900),
                            prices: Default::default(),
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
                            emails_monthly_limit: None, feature_flags: Default::default(),
                            custom_quotas: Default::default(), overage_rates: Default::default(),
                            metadata: Map::new(),
                        },
                        now,
                    )
                    .await?;
                    let keys = crate::tests_fixtures::test_platform_keys();
                    let _ = PlatformBillingService::start_tenant_subscription(
                        env.billing(),
                        Some(env.store()),
                        &env.event_sink,
                        &plat_ctx,
                        &keys,
                        StartTenantSubscriptionInput {
                            shop_id: shop_c.clone(), plan_key: "starter".into(),
                            plan_version: None, currency_code: Some(CurrencyCode::INR),
                            override_contracted_price_minor: None, is_grandfathered: None,
                            mandate_id: None, coupon_code: None, gst_treatment: None,
                            buyer_country_code: Some("IN".into()), buyer_state_code: Some("27".into()),
                            buyer_gstin: None, b2b_net_terms_days: None, timezone: None,
                            timezone_offset_secs: None, anchor_day_policy: None,
                            custom_anchor_day: None, follow_calendar_months: None,
                            domain_binding_host: None, verify_store_exists: true,
                            idempotency_key: "sub_halt_1".into(), metadata: Map::new(),
                        },
                        now,
                    )
                    .await?;
                    env.store()
                        .exec_batch_atomic(vec![
                            SqlStmt::new(
                                "INSERT INTO shop_memberships (id, shop_id, user_id, role_id, custom_permissions_json, is_owner, is_active, token_version, created_at_ms, updated_at_ms)
                                 VALUES (?, ?, ?, ?, '[]', 1, 1, 1, ?, ?)",
                                vec![
                                    storeos_kernel::types::UlidId::new().to_string().into(),
                                    (&shop_c).into(),
                                    (&owner_c).into(),
                                    RoleId::new().to_string().into(),
                                    now.into(),
                                    now.into(),
                                ],
                            ),
                            SqlStmt::new(
                                "UPDATE stores SET subscription_state = 'HALTED' WHERE id = ?",
                                vec![(&shop_c).into()],
                            ),
                        ])
                        .await?;
                    Ok::<_, EngineError>(())
                })
            })
            .await
            .expect("exec")
            .expect("seed halted");

        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth_hdr = format!("Bearer {owner_jwt}");
        let app = Router::new().merge(admin_core_router()).merge(admin_ops_router());
        let mut router = build_gateway_router(state.clone(), app, GatewayConfig::default());

        let (st_blocked, blk_body) = call_json(
            &mut router,
            Method::POST,
            "/admin/products",
            &[("authorization", &auth_hdr)],
            Some(json!({ "title": "Blocked Shirt" })),
        )
        .await;
        assert_eq!(st_blocked, StatusCode::PAYMENT_REQUIRED);
        assert_eq!(json_str(&blk_body, &["error", "code"]), Some("SUBSCRIPTION_HALTED"));

        let (st_usage, _) = call_json(
            &mut router,
            Method::GET,
            "/admin/billing/usage",
            &[("authorization", &auth_hdr)],
            None,
        )
        .await;
        assert_eq!(st_usage, StatusCode::OK);

        let (st_topup, top_body) = call_json(
            &mut router,
            Method::POST,
            "/admin/billing/wallet/topup",
            &[("authorization", &auth_hdr)],
            Some(json!({ "amount_minor": 50_000, "idempotency_key": "top_rec_1" })),
        )
        .await;
        assert_eq!(st_topup, StatusCode::CREATED);
        assert!(json_str(&top_body, &["data", "invoice", "invoice_number"]).is_some());

        state
            .try_run_local({
                let s = shop.clone();
                move |env| {
                    Box::pin(async move {
                        env.store()
                            .exec_batch_atomic(vec![SqlStmt::new(
                                "UPDATE stores SET subscription_state = 'ACTIVE' WHERE id = ?",
                                vec![(&s).into()],
                            )])
                            .await
                            .map(|_| ())
                    })
                }
            })
            .await
            .expect("exec")
            .expect("reactivate");

        let (st_prod, _) = call_json(
            &mut router,
            Method::POST,
            "/admin/products",
            &[("authorization", &auth_hdr)],
            Some(json!({ "title": "Active Cotton Kurta" })),
        )
        .await;
        assert_eq!(st_prod, StatusCode::CREATED);

        let (st_pre, pre) = call_json(
            &mut router,
            Method::POST,
            "/admin/files/presign",
            &[("authorization", &auth_hdr)],
            Some(json!({
                "purpose": "product_media",
                "file_name": "kurta-hero.webp",
                "mime_type": "image/webp",
                "size_bytes": 18_500
            })),
        )
        .await;
        assert_eq!(st_pre, StatusCode::OK);
        assert!(json_str(&pre, &["data", "upload_url"]).is_some());

        let (st_cfg, _) = call_json(
            &mut router,
            Method::POST,
            "/admin/tax/config",
            &[("authorization", &auth_hdr)],
            Some(json!({ "seller_state_code": "27" })),
        )
        .await;
        assert_eq!(st_cfg, StatusCode::CREATED);

        let (st_prof, prof_body) = call_json(
            &mut router,
            Method::POST,
            "/admin/tax/profiles",
            &[("authorization", &auth_hdr)],
            Some(json!({
                "legal_name": "StoreOS Merchants Pvt Ltd",
                "gstin": "27ABCDE1234F1Z0",
                "address_line_1": "12 MG Road",
                "city": "Mumbai",
                "pincode": "400001",
                "invoice_prefix": "INV"
            })),
        )
        .await;
        assert_eq!(st_prof, StatusCode::CREATED);
        let prof_id = json_str(&prof_body, &["data", "id"]).expect("prof id");

        let (st_inv, inv_body) = call_json(
            &mut router,
            Method::POST,
            "/admin/tax/invoices",
            &[("authorization", &auth_hdr)],
            Some(json!({
                "gstin_profile_id": prof_id,
                "order_id": storeos_kernel::types::OrderId::new().to_string(),
                "buyer_name": "Riya Patel",
                "buyer_state_code": "27",
                "buyer_pincode": "400002",
                "sku": "KURTA-01",
                "title": "Cotton Kurta",
                "hsn_code": "6206",
                "qty": 1,
                "unit_price_minor": 10_000,
                "gst_rate_ppm": 50_000
            })),
        )
        .await;
        assert_eq!(st_inv, StatusCode::CREATED);
        let inv_id = json_str(&inv_body, &["data", "invoice", "id"]).expect("inv id");

        let (st_render, render_body) = call_json(
            &mut router,
            Method::GET,
            &format!("/admin/tax/invoices/{inv_id}/render-payload"),
            &[("authorization", &auth_hdr)],
            None,
        )
        .await;
        assert_eq!(st_render, StatusCode::OK);
        assert!(json_str(&render_body, &["data", "verification_hmac"]).is_some());
    });
}

#[test]
fn platform_ops_blocks_wildcard_scope_creates_plan_payout_and_flips_runtime_switch() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;

        let wild_jwt = mint_platform_jwt(&state, &["*:*"], now);
        let scoped_jwt = mint_platform_jwt(
            &state,
            &[
                "platform_controls:read", "platform_plan:create", "platform_partner:create",
                "platform_fee_rule:update", "platform_payout:create", "platform_runtime:read",
                "platform_runtime:update", "platform_heavy_jobs:create",
            ],
            now,
        );
        let mut router = build_gateway_router(state, platform_router(), GatewayConfig::default());

        let (st_wild, _) = call_json(
            &mut router, Method::GET, "/platform/controls",
            &[("authorization", &format!("Bearer {wild_jwt}"))], None,
        ).await;
        assert_eq!(st_wild, StatusCode::FORBIDDEN, "bare *:* MUST fail closed");

        let scoped_auth = format!("Bearer {scoped_jwt}");
        let (st_plan, _) = call_json(
            &mut router, Method::POST, "/platform/plans",
            &[("authorization", &scoped_auth)],
            Some(json!({ "plan_key": "pro_scale", "display_name": "Pro Scale", "price_minor": 199_900, "platform_fee_bps": 100 })),
        ).await;
        assert_eq!(st_plan, StatusCode::CREATED);

        let (st_part, part_body) = call_json(
            &mut router, Method::POST, "/platform/partners",
            &[("authorization", &scoped_auth)],
            Some(json!({
                "shop_id": shop.as_str(), "partner_kind": "AFFILIATE",
                "slug": "partner-alpha", "legal_name": "Alpha Distributors LLP",
                "default_share_bps": 1000, "pan_number": "AABCA1234B"
            })),
        ).await;
        assert_eq!(st_part, StatusCode::CREATED);
        let pid = json_str(&part_body, &["data", "id"]).expect("partner id");

        let (st_ldc, ldc_body) = call_json(
            &mut router, Method::POST, "/platform/payouts/ldc",
            &[("authorization", &scoped_auth)],
            Some(json!({
                "partner_id": pid, "fy_label": "2026-27", "certificate_no": "LDC2026001",
                "tds_section": "194O", "concessional_rate_bps": 100,
                "limit_minor": 50_000_000, "valid_from_ms": now - 10_000, "valid_until_ms": now + 10_000_000
            })),
        ).await;
        assert_eq!(st_ldc, StatusCode::CREATED);
        assert_eq!(json_str(&ldc_body, &["data", "tds_section"]), Some("194O"));

        let (st_sw, sw_body) = call_json(
            &mut router, Method::POST, "/platform/runtime/switch",
            &[("authorization", &scoped_auth)],
            Some(json!({ "active_tier": "cf_paid5", "expected_version": 1 })),
        ).await;
        assert_eq!(st_sw, StatusCode::OK);
        assert_eq!(json_str(&sw_body, &["data", "outbox_mode"]), Some("cf_queue"));

        let (st_q, q_body) = call_json(
            &mut router, Method::GET, "/platform/runtime/quota-status",
            &[("authorization", &scoped_auth)], None,
        ).await;
        assert_eq!(st_q, StatusCode::OK);
        assert_eq!(json_str(&q_body, &["data", "severity"]), Some("healthy"));

        let (st_hj, hj_body) = call_json(
            &mut router, Method::POST, "/platform/heavy-jobs",
            &[("authorization", &scoped_auth)],
            Some(json!({ "shop_id": shop.as_str(), "job_kind": "MONTHLY_CA_ZIP", "params": { "month": "2026-12" } })),
        ).await;
        assert_eq!(st_hj, StatusCode::ACCEPTED);
        assert!(json_str(&hj_body, &["data", "job_id"]).is_some());
        let _ = PlatformLedgerStatus::Pending;
    });
}
