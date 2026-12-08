#![allow(clippy::expect_used)]

use crate::build_router;
use crate::gateway::edge_guard::GatewayService;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use serde_json::{json, Map, Value};
use storeos_auth::{sign_hs256_jwt, AuthJwtClaims};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    Actor, AuthIdentityId, CurrencyCode, EngineError, RequestContext, ShopId, SubscriptionState,
    UlidId, UserId,
};
use storeos_store::{CreateStoreInput, StoreCurrencyInput, StoreService};
use tower_service::Service;

fn mint_jwt(state: &AppState, actor_type: &str, uid: &str, entity_id: Option<&str>, shop: Option<&ShopId>, plat_perms: Vec<&str>, now: i64) -> String {
    let iat = now.div_euclid(1_000);
    let mut app_meta = Map::new();
    if !plat_perms.is_empty() { app_meta.insert("platform_permissions".into(), json!(plat_perms)); }
    let claims = AuthJwtClaims {
        actor_id: uid.to_string(), actor_type: actor_type.to_string(), auth_identity_id: AuthIdentityId::new(),
        auth_provider: Some("emailpass".into()), shop_id: shop.cloned(), token_version: 1, mfa_enabled: false,
        mfa_challenge_completed_at: None, app_metadata: app_meta, user_metadata: Map::new(),
        purpose: None, jti: None, entity_id: entity_id.map(ToString::to_string), iat, exp: iat + 3_600,
    };
    sign_hs256_jwt(&claims, state.jwt_secret()).expect("jwt").expose_secret().to_string()
}

async fn seed_shop_and_owner(state: &AppState, now: i64) -> (ShopId, UserId, String) {
    let shop = ShopId::new();
    let owner = UserId::new();
    state
        .try_run_local({
            let s = shop.clone();
            let u = owner.clone();
            move |env| {
                Box::pin(async move {
                    let ctx = RequestContext::try_new(s.clone(), Actor::PlatformAdmin { user_id: u.clone() }, CurrencyCode::INR, SubscriptionState::Active)?;
                    StoreService::create_store(env.store(), &env.event_sink, &ctx, CreateStoreInput {
                        name: "Phase1 Comms Shop".into(), slug: format!("p1-comms-{}", s.as_str()[..8].to_ascii_lowercase()),
                        primary_domain: Some("demo-merchant.example.com".into()), timezone: Some("Asia/Kolkata".into()),
                        default_sales_channel_id: None, default_region_id: None, default_location_id: None,
                        supported_currencies: vec![StoreCurrencyInput { currency_code: "inr".into(), is_default: true }],
                        supported_locales: vec!["en-IN".into()], metadata: Map::new(), company_id: None,
                        default_country_code: Some("IN".into()), store_mode: None, weight_unit: None, unit_system: None, order_id_suffix: None, supported_locale_configs: None,
                    }, now).await?;
                    env.store().exec_batch_atomic(vec![SqlStmt::new(
                        "INSERT INTO shop_memberships (id, shop_id, user_id, role_id, role_preset, custom_permissions_json, is_owner, is_active, token_version, created_at_ms, updated_at_ms) VALUES (?, ?, ?, NULL, 'owner', '[]', 1, 1, 1, ?, ?)",
                        vec![UlidId::new().as_str().into(), (&s).into(), u.as_str().into(), now.into(), now.into()],
                    )]).await?;
                    Ok::<_, EngineError>(())
                })
            }
        })
        .await.expect("exec").expect("seed store");
    let jwt = mint_jwt(state, "user", owner.as_str(), None, Some(&shop), vec![], now);
    (shop, owner, jwt)
}

async fn call_j(router: &mut GatewayService<Router>, method: Method, uri: &str, headers: &[(&str, &str)], body: Option<Value>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "demo-merchant.example.com");
    for (k, v) in headers { b = b.header(*k, *v); }
    let req = match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(serde_json::to_vec(&v).expect("json"))).expect("req"),
        None => b.body(Body::empty()).expect("req"),
    };
    let resp = router.call(req).await.expect("call");
    let st = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("bytes");
    let val = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
    (st, val)
}

fn jstr<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(v, |cur, p| cur.get(*p))?.as_str()
}

#[test]
fn admin_users_invites_rbac_roles_and_api_keys_no_secret_leak() {
    futures::executor::block_on(async {
        let now = 1_780_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (_shop, _, jwt) = seed_shop_and_owner(&state, now).await;
        let auth = format!("Bearer {jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_mem, mem_v) = call_j(&mut router, Method::POST, "/admin/memberships", &h, Some(json!({
            "email": "packer1@craftshop.in", "role_preset": "Packer", "custom_permissions": [],
            "is_owner": false, "first_name": "Kiran", "allowed_shift_start_ist": 9, "allowed_shift_end_ist": 18
        }))).await;
        assert_eq!(st_mem, StatusCode::CREATED, "add member: {mem_v}");
        let uid = jstr(&mem_v, &["data", "user", "id"]).expect("uid").to_string();
        let mid = jstr(&mem_v, &["data", "membership", "id"]).expect("mid").to_string();

        let (_st_m2, mem2_v) = call_j(&mut router, Method::POST, "/admin/memberships", &h, Some(json!({
            "email": "packer2@craftshop.in", "role_preset": "Packer", "custom_permissions": [],
            "is_owner": false, "first_name": "Mohan", "allowed_shift_start_ist": 9, "allowed_shift_end_ist": 18
        }))).await;
        let uid2 = jstr(&mem2_v, &["data", "user", "id"]).expect("uid2").to_string();

        assert_eq!(call_j(&mut router, Method::GET, "/admin/memberships", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::PATCH, &format!("/admin/memberships/{mid}"), &h, Some(json!({ "allowed_shift_start_ist": 10, "allowed_shift_end_ist": 19 }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/admin/memberships/{mid}/panic-revoke"), &h, Some(json!({}))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::DELETE, &format!("/admin/memberships/{mid}"), &h, None).await.0, StatusCode::OK);

        assert_eq!(call_j(&mut router, Method::GET, "/admin/users", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, &format!("/admin/users/{uid2}"), &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::PATCH, &format!("/admin/users/{uid2}"), &h, Some(json!({ "first_name": "Raju" }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::DELETE, &format!("/admin/users/{uid2}"), &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/admin/users/{uid2}/restore"), &h, None).await.0, StatusCode::OK);

        let (st_inv, inv_v) = call_j(&mut router, Method::POST, "/admin/invites", &h, Some(json!({
            "email": "cashier2@craftshop.in", "role_preset": "Packer", "custom_permissions": []
        }))).await;
        assert_eq!(st_inv, StatusCode::CREATED, "invite: {inv_v}");
        assert!(!inv_v.to_string().contains("token_hash"));
        let inv_id = jstr(&inv_v, &["data", "invite", "id"]).expect("inv_id").to_string();
        let (st_inv_l, inv_lv) = call_j(&mut router, Method::GET, "/admin/invites", &h, None).await;
        assert_eq!(st_inv_l, StatusCode::OK);
        assert!(!inv_lv.to_string().contains("token_hash") && !inv_lv.to_string().contains("raw_token"));
        assert_eq!(call_j(&mut router, Method::POST, &format!("/admin/invites/{inv_id}/resend"), &h, Some(json!({}))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::DELETE, &format!("/admin/invites/{inv_id}"), &h, None).await.0, StatusCode::OK);

        let (st_pol, pol_v) = call_j(&mut router, Method::POST, "/admin/rbac/policies", &h, Some(json!({ "resource": "product", "operation": "read", "name": "ProdRead" }))).await;
        assert_eq!(st_pol, StatusCode::CREATED, "policy: {pol_v}");
        let pol_id = jstr(&pol_v, &["data", "id"]).expect("pol_id").to_string();
        assert_eq!(call_j(&mut router, Method::GET, "/admin/rbac/policies", &h, None).await.0, StatusCode::OK);

        let (st_role, role_v) = call_j(&mut router, Method::POST, "/admin/rbac/roles", &h, Some(json!({ "name": "catalog-viewer", "policy_ids": [pol_id], "parent_role_ids": [] }))).await;
        assert_eq!(st_role, StatusCode::CREATED, "role: {role_v}");
        let role_id = jstr(&role_v, &["data", "id"]).expect("role_id").to_string();
        assert_eq!(call_j(&mut router, Method::GET, "/admin/rbac/roles", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, &format!("/admin/rbac/roles/{role_id}"), &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::PATCH, &format!("/admin/rbac/roles/{role_id}"), &h, Some(json!({ "expected_version": 1, "description": "Catalog read only" }))).await.0, StatusCode::OK);

        let (st_as, as_v) = call_j(&mut router, Method::POST, "/admin/rbac/assignments", &h, Some(json!({ "role_id": role_id, "reference": "user", "reference_id": uid }))).await;
        assert_eq!(st_as, StatusCode::CREATED, "assign: {as_v}");
        let as_id = jstr(&as_v, &["data", "id"]).expect("as_id").to_string();
        assert_eq!(call_j(&mut router, Method::GET, "/admin/rbac/assignments", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::DELETE, &format!("/admin/rbac/assignments/{as_id}"), &h, None).await.0, StatusCode::OK);

        let (st_k, k_v) = call_j(&mut router, Method::POST, "/admin/api-keys", &h, Some(json!({ "title": "CI Secret", "key_type": "secret", "is_live": false, "allowed_origins": [], "allowed_domain_ids": [], "sales_channel_ids": [] }))).await;
        assert_eq!(st_k, StatusCode::CREATED, "api key: {k_v}");
        let (key_id, raw_tok) = (jstr(&k_v, &["data", "api_key", "id"]).expect("key_id").to_string(), jstr(&k_v, &["data", "token"]).expect("one-time token").to_string());
        for path in ["/admin/api-keys", &format!("/admin/api-keys/{key_id}")] {
            let (st, v) = call_j(&mut router, Method::GET, path, &h, None).await;
            assert_eq!(st, StatusCode::OK);
            let s = v.to_string();
            assert!(!s.contains(&raw_tok) && !s.contains("token_hash") && !s.contains("salt"));
        }
        assert_eq!(call_j(&mut router, Method::PATCH, &format!("/admin/api-keys/{key_id}"), &h, Some(json!({ "title": "Renamed CI Key" }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/admin/api-keys/{key_id}/revoke"), &h, Some(json!({ "reason": "rotation" }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::DELETE, &format!("/admin/api-keys/{key_id}"), &h, None).await.0, StatusCode::OK);
    });
}

#[cfg(feature = "surface-billing-ops")]
#[test]
fn admin_notification_and_mailbox_domains_threads_webhooks() {
    futures::executor::block_on(async {
        let now = 1_780_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, jwt) = seed_shop_and_owner(&state, now).await;
        let auth = format!("Bearer {jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        assert_eq!(call_j(&mut router, Method::GET, "/admin/notifications/policy", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::PUT, "/admin/notifications/policy", &h, Some(json!({ "byo_sms_enabled": true, "india_dlt_enabled": true, "dlt_principal_entity_id": "1101592837123456" }))).await.0, StatusCode::OK);

        let (st_br, br_v) = call_j(&mut router, Method::POST, "/admin/notifications/bridges", &h, Some(json!({
            "name": "GasMail", "preset_kind": "GOOGLE_APPS_SCRIPT_EMAIL", "channel": "EMAIL", "endpoint_url": "https://script.google.com/macros/s/AKfycbxBridgeTest/exec",
            "body_auth_token_field": "secret", "auth_token": "secret_bridge_tok_999", "is_enabled": true
        }))).await;
        assert_eq!(st_br, StatusCode::CREATED, "bridge: {br_v}");
        let (st_brl, brl_v) = call_j(&mut router, Method::GET, "/admin/notifications/bridges", &h, None).await;
        assert_eq!(st_brl, StatusCode::OK);
        for s in [br_v.to_string(), brl_v.to_string()] { assert!(!s.contains("secret_bridge_tok_999") && !s.contains("auth_secret_sealed")); }

        assert_eq!(call_j(&mut router, Method::POST, "/admin/notifications/dlt-templates", &h, Some(json!({
            "template_key": "ord_sms", "locale_code": "en-IN", "channel": "SMS", "pe_id": "1101592837123456",
            "sender_id": "STRSOS", "dlt_template_id": "1107169912345678", "body_text": "Order {#var#} placed", "approval_status": "APPROVED", "variables_sample": { "1": "ORD1" }
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/admin/notifications/rules", &h, Some(json!({
            "name": "ord_buyer", "event_glob": "order.placed", "is_credential_safe": false, "sort_order": 1, "stop_processing": false,
            "is_enabled": true, "audience_type": "BUYER", "channel_cascade": ["EMAIL"], "template_key": "order_ok", "topic_key": "orders", "delay_secs": 0, "cooldown_secs": 0, "order_group_dedup": false
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, "/admin/notifications/rules", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/admin/notifications/routes", &h, Some(json!({ "channel": "EMAIL", "provider_handle": "byo_resend_1", "mailbox_provider": "RESEND", "is_byo": true, "priority_rank": 10, "is_enabled": true, "rate_per_min_cap": 60 }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, "/admin/notifications/routes", &h, None).await.0, StatusCode::OK);

        let (st_bell, bell_v) = call_j(&mut router, Method::POST, "/admin/notifications/bell", &h, Some(json!({ "surface": "ADMIN", "category": "ORDER", "title": "New order", "body": "Paid", "required_privileges": [], "admin_only": false }))).await;
        assert_eq!(st_bell, StatusCode::CREATED, "bell: {bell_v}");
        let bell_id = jstr(&bell_v, &["data", "id"]).expect("bell_id").to_string();
        assert_eq!(call_j(&mut router, Method::GET, "/admin/notifications/bell?surface=ADMIN&limit=10", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/admin/notifications/bell/{bell_id}/read"), &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::DELETE, &format!("/admin/notifications/bell/{bell_id}"), &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/admin/notifications/preferences", &h, Some(json!({ "channel": "EMAIL", "target_recipient": "buyer@craftshop.in", "topic_key": "marketing", "opted_in": false }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/admin/notifications/suppressions", &h, Some(json!({ "raw_phone": "+919876543210", "reason": "MANUAL_BLOCK", "source_provider": "ADMIN" }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, "/admin/notifications/suppressions", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/admin/notifications/drain", &h, Some(json!({ "limit": 10 }))).await.0, StatusCode::OK);

        assert_eq!(call_j(&mut router, Method::GET, "/admin/mailbox/policy", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::PUT, "/admin/mailbox/forwarding", &h, Some(json!({ "forwarding_enabled": true, "forwarding_fallback_on_exhausted": true, "forwarding_target_email": "owner@craftshop.in", "mark_verified": true }))).await.0, StatusCode::OK);
        let (st_dom, dom_v) = call_j(&mut router, Method::POST, "/admin/mailbox/domains", &h, Some(json!({ "host": "mail.craftshop.in", "email_provider": "RESEND", "mx_mode": "EXTERNAL_COEXIST" }))).await;
        assert_eq!(st_dom, StatusCode::CREATED, "mail dom: {dom_v}");
        let (dom_id, txt_val) = (jstr(&dom_v, &["data", "id"]).expect("dom_id").to_string(), jstr(&dom_v, &["data", "website_txt_value"]).expect("txt").to_string());
        assert_eq!(call_j(&mut router, Method::GET, "/admin/mailbox/domains", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/admin/mailbox/domains/{dom_id}/verify"), &h, Some(json!({ "verify_website": true, "verify_email": true, "observed_txt_records": [txt_val] }))).await.0, StatusCode::OK);

        let (st_pr, pr_v) = call_j(&mut router, Method::POST, "/admin/mailbox/providers", &h, Some(json!({
            "provider": "RESEND", "channel": "EMAIL", "is_byo": true, "is_platform_lane": false, "is_enabled": true,
            "from_email": "support@mail.craftshop.in", "api_secret": "re_secret_key_5555"
        }))).await;
        assert_eq!(st_pr, StatusCode::OK, "provider: {pr_v}");
        assert!(!pr_v.to_string().contains("re_secret_key_5555"));
        let (st_prl, prl_v) = call_j(&mut router, Method::GET, "/admin/mailbox/providers", &h, None).await;
        assert_eq!(st_prl, StatusCode::OK);
        assert!(!prl_v.to_string().contains("re_secret_key_5555"));

        assert_eq!(call_j(&mut router, Method::POST, "/admin/mailbox/templates", &h, Some(json!({
            "template_key": "order_ok", "locale_code": "en-IN", "channel": "EMAIL",
            "subject_tpl": "Order {{n}}", "html_tpl": "<p>Hi</p>", "text_tpl": "Hi", "is_active": true
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/admin/mailbox/suppressions", &h, Some(json!({
            "email": "bounced@example.com", "reason": "MANUAL_BLOCK", "source_provider": "ADMIN"
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, "/admin/mailbox/suppressions", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/admin/mailbox/aliases", &h, Some(json!({
            "alias_email": "support@mail.craftshop.in", "display_name": "Support", "domain_id": dom_id, "is_enabled": true
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, "/admin/mailbox/aliases", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, "/admin/mailbox/threads", &h, None).await.0, StatusCode::FORBIDDEN);
        state.try_run_local({ let s = shop.clone(); move |env| Box::pin(async move {
            let pctx = RequestContext::try_new(s, Actor::PlatformAdmin { user_id: UserId::new() }, CurrencyCode::INR, SubscriptionState::Active)?;
            storeos_mailbox::MailboxService::set_platform_inbox_policy(env.mail(), &env.event_sink, &pctx, storeos_mailbox::inputs::SetPlatformInboxPolicyInput {
                inbox_enabled: true, mail_pool_slot: None, storage_quota_bytes: None, min_msg_charge_bytes: None, max_stored_messages: None, otp_daily_limit: None,
            }, now).await
        }) }).await.expect("exec").expect("enable inbox");
        assert_eq!(call_j(&mut router, Method::GET, "/admin/mailbox/threads", &h, None).await.0, StatusCode::OK);

        let (st_wh, wh_v) = call_j(&mut router, Method::POST, "/admin/mailbox/webhooks", &h, Some(json!({
            "target_url": "https://hooks.craftshop.in/events", "event_globs": ["order.*"],
            "signing_secret": "whsec_secret_key_9999", "is_enabled": true
        }))).await;
        assert_eq!(st_wh, StatusCode::CREATED, "webhook: {wh_v}");
        assert!(!wh_v.to_string().contains("whsec_secret_key_9999"));
        let (st_whl, whl_v) = call_j(&mut router, Method::GET, "/admin/mailbox/webhooks", &h, None).await;
        assert_eq!(st_whl, StatusCode::OK);
        assert!(!whl_v.to_string().contains("whsec_secret_key_9999"));
        assert_eq!(call_j(&mut router, Method::POST, "/admin/mailbox/archive-closed", &h, Some(json!({ "cutoff_days": 30 }))).await.0, StatusCode::OK);
    });
}

#[cfg(feature = "surface-commerce")]
#[test]
fn vendor_and_rider_cross_entity_idor_returns_404() {
    use storeos_fulfillment::models::FulfillmentWorkflowMode;
    use storeos_fulfillment::models_inputs::{CreateFulfillmentInput, CreateFulfillmentItemInput};
    use storeos_fulfillment::repository_ops::FulfillmentOpsRepository;
    use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
    use storeos_kernel::types::{Paise, SellerId};
    use storeos_stock_location::{CreateStockLocationInput, StockLocationService};
    use storeos_tracking::{geo_e7::CoordE7, models_fleet::{DeliveryTaskKind, VehicleType}, models_telemetry::{AssignTaskInput, CreateDeliveryTaskInput, CreateRiderInput, CreateVehicleInput, StartShiftInput}, service_dispatch::DispatchService, service_fleet::FleetService};

    futures::executor::block_on(async {
        let now = 1_780_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, owner, _) = seed_shop_and_owner(&state, now).await;
        let (seller_a, seller_b) = (SellerId::new(), SellerId::new());
        let (ua, ub, r1_u, r2_u) = (UserId::new(), UserId::new(), UserId::new(), UserId::new());

        let (fid, fitem_id, task_id, r1_id, r2_id) = state.try_run_local({
            let (s, o, sa, sb, ua_c, ub_c, r1u, r2u) = (shop.clone(), owner.clone(), seller_a.clone(), seller_b.clone(), ua.clone(), ub.clone(), r1_u.clone(), r2_u.clone());
            move |env| Box::pin(async move {
                let owner_ctx = RequestContext::try_new(s.clone(), Actor::MerchantMember { user_id: o, shop_id: s.clone(), role_id: storeos_kernel::types::RoleId::new(), is_owner: true, permissions: vec![] }, CurrencyCode::INR, SubscriptionState::Active)?;
                env.store().exec_batch_atomic(vec![
                    SqlStmt::new("INSERT INTO orchestrator_vendor_members (id, shop_id, user_id, vendor_id, member_state, created_at_ms) VALUES (?, ?, ?, ?, 'ACTIVE', ?)", vec![UlidId::new().as_str().into(), (&s).into(), (&ua_c).into(), sa.as_str().into(), now.into()]),
                    SqlStmt::new("INSERT INTO orchestrator_vendor_members (id, shop_id, user_id, vendor_id, member_state, created_at_ms) VALUES (?, ?, ?, ?, 'ACTIVE', ?)", vec![UlidId::new().as_str().into(), (&s).into(), (&ub_c).into(), sb.as_str().into(), now.into()]),
                ]).await?;
                let loc = StockLocationService::create_stock_location(env.store(), &env.event_sink, &owner_ctx, CreateStockLocationInput { name: "Hub B".into(), origin_state_code: Some("27".into()), priority_rank: Some(1), ..Default::default() }, now).await?;
                let ful = FulfillmentLifecycleService::create_fulfillment(env.store(), &env.event_sink, &owner_ctx, CreateFulfillmentInput {
                    seller_id: Some(sb), order_id: None, order_group_id: None, location_id: loc.id.clone(), shipping_option_id: None, provider_id: "manual_default".into(),
                    workflow_mode: FulfillmentWorkflowMode::TwoStepPickShip, is_return: false, requires_shipping: true, collectable_cod_minor: Paise(5_000), cod_advance_paid_minor: Paise::ZERO, value_of_goods_minor: Paise(5_000),
                    delivery_address: Default::default(), delivery_otp_required: false,
                    items: vec![CreateFulfillmentItemInput { line_item_id: None, variant_id: None, inventory_item_id: None, title: "Saree".into(), sku: "SR-1".into(), barcode: None, hsn_code: Some("5407".into()), quantity: 1, unit_weight_grams: 300, length_mm: 100, width_mm: 100, height_mm: 40, lot_code: None }],
                    data: json!({}), metadata: json!({}),
                }, now).await?;
                let fitem_id = FulfillmentOpsRepository::list_items(env.store(), &s, &ful.id).await?.first().expect("item").id.to_string();
                let r1 = FleetService::create_rider(env.store(), &env.event_sink, &owner_ctx, None, CreateRiderInput { user_id: r1u, seller_id: None, display_name: "Rider One".into(), phone_raw: "+919876543211".into(), license_no: None, license_expiry_ms: None }, now).await?;
                let r2 = FleetService::create_rider(env.store(), &env.event_sink, &owner_ctx, None, CreateRiderInput { user_id: r2u, seller_id: None, display_name: "Rider Two".into(), phone_raw: "+919876543212".into(), license_no: None, license_expiry_ms: None }, now).await?;
                let veh = FleetService::create_vehicle(env.store(), &owner_ctx, CreateVehicleInput { registration_no: "MH02XX1111".into(), vehicle_type: VehicleType::Bike, max_payload_grams: 20_000, max_volume_cm3: 50_000, current_odometer_meters: 100 }, now).await?;
                FleetService::start_shift(env.store(), &owner_ctx, StartShiftInput { rider_id: r2.id.clone(), vehicle_id: Some(veh.id.as_str().to_string()), stock_location_id: loc.id.clone(), start_coord: None }, now).await?;
                let task = DispatchService::create_delivery_task(env.store(), &env.event_sink, &owner_ctx, CreateDeliveryTaskInput {
                    seller_id: None, fulfillment_id: ful.id.clone(), order_id: None, order_group_id: None, stock_location_id: Some(loc.id), task_kind: DeliveryTaskKind::ForwardDelivery,
                    pickup_coord: CoordE7::new(190_760_000, 728_777_000)?, drop_coord: CoordE7::new(190_860_000, 728_877_000)?, drop_pin: Some("400001".into()), promised_arrival_ms: Some(now + 3_600_000), weight_grams: 300, collectable_cod_minor: Paise(5_000), otp_raw: Some("1234".into()), stops: vec![],
                }, now).await?;
                let lock_store = std::rc::Rc::new(crate::adapters::lock_store::OwnedLocalLockStore(env.clone()));
                DispatchService::assign_task(env.store(), lock_store.as_ref(), &env.event_sink, &owner_ctx, AssignTaskInput { task_id: task.id.clone(), rider_id: r2.id.clone(), vehicle_id: Some(veh.id) }, now).await?;
                Ok::<_, EngineError>((ful.id, fitem_id, task.id, r1.id, r2.id))
            })
        }).await.expect("exec").expect("seed vendor/rider");

        let ha = format!("Bearer {}", mint_jwt(&state, "user", ua.as_str(), None, Some(&shop), vec![], now));
        let hb = format!("Bearer {}", mint_jwt(&state, "user", ub.as_str(), None, Some(&shop), vec![], now));
        let hr1 = format!("Bearer {}", mint_jwt(&state, "rider", r1_u.as_str(), Some(r1_id.as_str()), Some(&shop), vec![], now));
        let hr2 = format!("Bearer {}", mint_jwt(&state, "rider", r2_u.as_str(), Some(r2_id.as_str()), Some(&shop), vec![], now));
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_p, p_v) = call_j(&mut router, Method::POST, "/vendor/products", &[("authorization", hb.as_str())], Some(json!({ "title": "Seller B Kurta", "mrp_minor": 99900 }))).await;
        assert_eq!(st_p, StatusCode::CREATED, "vendor create product: {p_v}");
        let prod_id = jstr(&p_v, &["data", "id"]).expect("prod_id").to_string();
        assert_eq!(call_j(&mut router, Method::GET, &format!("/vendor/products/{prod_id}"), &[("authorization", ha.as_str())], None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call_j(&mut router, Method::PATCH, &format!("/vendor/products/{prod_id}"), &[("authorization", ha.as_str())], Some(json!({ "title": "Hijack" }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call_j(&mut router, Method::GET, &format!("/vendor/products/{prod_id}"), &[("authorization", hb.as_str())], None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::PATCH, &format!("/vendor/products/{prod_id}"), &[("authorization", hb.as_str())], Some(json!({ "title": "Seller B Kurta Pro" }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/vendor/fulfillments/{fid}/edd"), &[("authorization", ha.as_str())], Some(json!({ "origin_pincode": "400001", "dest_pincode": "110001", "provider_id": "manual_default", "mode": "SURFACE" }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/vendor/fulfillments/{fid}/edd"), &[("authorization", hb.as_str())], Some(json!({ "origin_pincode": "400001", "dest_pincode": "110001", "provider_id": "manual_default", "mode": "SURFACE" }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/vendor/fulfillments/{fid}/packing-slips"), &[("authorization", hb.as_str())], Some(json!({ "slip_number": "PS-1", "from_case_no": 1, "to_case_no": 1, "items": [{ "fulfillment_item_id": fitem_id, "sku": "SR-1", "packed_qty": 1, "net_weight_grams": 300 }] }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/vendor/fulfillments/{fid}/awb"), &[("authorization", hb.as_str())], Some(json!({ "awb_number": "AWBVEND001", "freight_cost_minor": 5000, "platform_fee_minor": 0 }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, &format!("/rider/tasks/{task_id}"), &[("authorization", hr1.as_str())], None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/rider/tasks/{task_id}/transition"), &[("authorization", hr1.as_str())], Some(json!({ "to_status": "EN_ROUTE_TO_PICKUP" }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call_j(&mut router, Method::GET, &format!("/rider/tasks/{task_id}"), &[("authorization", hr2.as_str())], None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/rider/tasks/{task_id}/transition"), &[("authorization", hr2.as_str())], Some(json!({ "to_status": "EN_ROUTE_TO_PICKUP" }))).await.0, StatusCode::OK);
    });
}

#[cfg(feature = "surface-billing-ops")]
fn plat_perms() -> Vec<&'static str> {
    vec![
        "platform_controls:read", "platform_controls:update", "platform_plan:read", "platform_plan:create",
        "platform_plan:update", "platform_coupon:create", "platform_mandate:read", "platform_mandate:create",
        "platform_mandate:update", "platform_subscription:read", "platform_subscription:create",
        "platform_subscription:update", "platform_fee_rule:create", "platform_fee_rule:update",
        "platform_partner:create", "platform_payout:create", "platform_payout:update",
        "platform_credit_note:create", "platform_wallet:read", "platform_wallet:create",
        "platform_quota:read", "platform_quota:write", "platform_cycle:update",
    ]
}

#[cfg(feature = "surface-billing-ops")]
#[test]
fn platform_controls_coupons_tenants_fees_and_sweep() {
    futures::executor::block_on(async {
        let now = 1_780_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _) = seed_shop_and_owner(&state, now).await;
        let plat_jwt = mint_jwt(&state, "platform_admin", UserId::new().as_str(), None, Some(&shop), plat_perms(), now);
        let hp = format!("Bearer {plat_jwt}");
        let h = [("authorization", hp.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        assert_eq!(call_j(&mut router, Method::POST, "/platform/plans/seed-presets", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/platform/plans", &h, Some(json!({ "plan_key": "ops_pro", "display_name": "Ops Pro", "price_minor": 99900, "platform_fee_bps": 200 }))).await.0, StatusCode::CREATED);
        assert_eq!(call_j(&mut router, Method::PATCH, "/platform/plans", &h, Some(json!({ "plan_key": "ops_pro", "bump_version": true, "price_minor": 119900 }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, "/platform/plans/ops_pro/versions/1", &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/platform/coupons", &h, Some(json!({ "code": "OPS25", "discount_kind": "PERCENT_BPS", "value": 2500, "eligible_plan_keys": ["ops_pro"] }))).await.0, StatusCode::CREATED);
        let (st_m, m_v) = call_j(&mut router, Method::POST, "/platform/mandates", &h, Some(json!({
            "shop_id": shop.as_str(), "provider_id": "razorpay", "mandate_kind": "UPI_AUTOPAY",
            "raw_mandate_ref": "ref_mand_1", "raw_mandate_token": "tok_mand_secret_888",
            "masked_instrument": "founder@okicici", "currency_code": "INR", "max_amount_minor": 1500000, "activate_immediately": false
        }))).await;
        assert_eq!(st_m, StatusCode::CREATED, "mandate: {m_v}");
        let mid = jstr(&m_v, &["data", "id"]).expect("mid").to_string();
        let (st_ml, ml_v) = call_j(&mut router, Method::GET, &format!("/platform/mandates/{}", shop.as_str()), &h, None).await;
        assert_eq!(st_ml, StatusCode::OK);
        assert!(!ml_v.to_string().contains("tok_mand_secret_888"));
        assert_eq!(call_j(&mut router, Method::POST, &format!("/platform/mandates/{mid}/activate"), &h, Some(json!({ "shop_id": shop.as_str(), "expected_version": 1 }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/platform/tenants/{}/subscribe", shop.as_str()), &h, Some(json!({
            "shop_id": shop.as_str(), "plan_key": "ops_pro", "plan_version": null, "currency_code": null,
            "override_contracted_price_minor": null, "is_grandfathered": null, "mandate_id": null, "coupon_code": null,
            "gst_treatment": null, "buyer_country_code": "IN", "buyer_state_code": "27", "buyer_gstin": null,
            "b2b_net_terms_days": 15, "timezone": null, "timezone_offset_secs": null, "anchor_day_policy": null,
            "custom_anchor_day": null, "follow_calendar_months": null, "domain_binding_host": null,
            "verify_store_exists": false, "idempotency_key": "sub-ops-1", "metadata": {}
        }))).await.0, StatusCode::CREATED);
        assert_eq!(call_j(&mut router, Method::POST, &format!("/platform/tenants/{}/switch-estimate", shop.as_str()), &h, Some(json!({ "target_plan_key": "ops_pro", "target_plan_version": 2 }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::PUT, &format!("/platform/tenants/{}/overrides", shop.as_str()), &h, Some(json!({ "shop_id": shop.as_str(), "override_gmv_fee_bps": 150 }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/platform/fee-rules", &h, Some(json!({
            "scope_kind": "TENANT_GATEWAY", "shop_id": shop.as_str(), "gateway_id": "razorpay", "priority": 10,
            "fee_mode": "PERCENT_BPS", "fee_bps": 100, "flat_minor": 0, "currency_code": "INR",
            "basis_include_tax": false, "basis_include_shipping": false, "fee_gst_rate_bps": 0
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/platform/fees/record", &h, Some(json!({
            "shop_id": shop.as_str(), "order_id": "ord_fee_1", "gateway_id": "razorpay", "currency_code": "INR",
            "item_subtotal_minor": 100000, "tax_minor": 0, "shipping_minor": 0, "platform_promo_discount_minor": 0, "qty": 1, "idempotency_key": "fee-ord-1"
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/platform/fees/reverse", &h, Some(json!({
            "shop_id": shop.as_str(), "order_id": "ord_fee_1", "refund_id": "ref_1", "refund_amount_minor": 50000, "order_gross_minor": 100000, "idempotency_key": "fee-rev-1"
        }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/platform/analytics/revenue-snapshot", &h, Some(json!({ "currency_code": "INR" }))).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::GET, &format!("/platform/wallets/{}", shop.as_str()), &h, None).await.0, StatusCode::OK);
        assert_eq!(call_j(&mut router, Method::POST, "/platform/billing-sweep", &h, None).await.0, StatusCode::OK);
    });
}

#[test]
fn platform_heavy_jobs_status_returns_job_record() {
    futures::executor::block_on(async {
        let now = 1_780_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _) = seed_shop_and_owner(&state, now).await;
        let plat_jwt = mint_jwt(&state, "platform_admin", UserId::new().as_str(), None, None, vec!["platform_heavy_jobs:read", "platform_heavy_jobs:create"], now);
        let hp = format!("Bearer {plat_jwt}");
        let h = [("authorization", hp.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());
        let (st_enq, enq_v) = call_j(&mut router, Method::POST, "/platform/heavy-jobs", &h, Some(json!({
            "shop_id": shop.as_str(), "job_kind": "MONTHLY_CA_ZIP", "params": { "month": "2026-12" }
        }))).await;
        assert!(st_enq.is_success(), "enqueue heavy job: {st_enq} {enq_v}");
        let job_id = jstr(&enq_v, &["data", "job_id"]).expect("job_id").to_string();
        let (st_get, get_v) = call_j(&mut router, Method::GET, &format!("/platform/heavy-jobs/{job_id}"), &h, None).await;
        assert_eq!(st_get, StatusCode::OK, "get heavy job: {get_v}");
        assert_eq!(jstr(&get_v, &["data", "id"]), Some(job_id.as_str()));
        assert_eq!(jstr(&get_v, &["data", "job_state"]), Some("QUEUED"));
    });
}
