//! Real SQLite TDD suite for longest-path-prefix routing, Punycode IDNA, CNAME verification,
//! Geo-IP bot safety, `hreflang`, open-redirect blocking, and CIDR/password/mode gates.
#![allow(clippy::expect_used)]

use crate::access_gate_service::{
    hash_gate_password, issue_gate_unlock_token, verify_gate_password, EdgeAccessDecision,
};
use crate::apply_migrations;
use crate::domain_models::{
    AddStoreDomainInput, DomainVerificationStatus, StorefrontAccessMode, UpsertStorePolicyInput,
};
use crate::domain_repository::StoreDomainRepository;
use crate::domain_service::StoreDomainService;
use crate::models::{
    CreateStoreInput, StoreCurrencyInput, StoreMode, StoreOperationalStatus,
    UpdateStoreClosureInput, UpdateStoreOperationalStatusInput, UpdateStoreSubscriptionInput,
};
use crate::redirect_service::{CreateStoreRedirectInput, RedirectMatchMode, StoreRedirectService};
use crate::route_resolver::EdgeRouteResolveInput;
use crate::service::StoreService;
use crate::test_sqlite::{owner, MemSqliteStore, TestSink};
use futures::executor::block_on;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, RequestContext, SecretString, ShopId, SubscriptionState,
    UserId,
};

#[test]
fn prefix_routing_punycode_cname_geoip_bot_hreflang_redirects_and_gates() {
    let db = MemSqliteStore::new();
    block_on(apply_migrations(&db, 1_000)).expect("migrations");
    let sink = TestSink::default();
    let shop = ShopId::new();
    let ctx = owner(shop.clone());

    let store = block_on(StoreService::create_store(
        &db,
        &sink,
        &ctx,
        CreateStoreInput {
            name: "Bücher Shop".into(),
            slug: "bucher-shop".into(),
            store_mode: Some(StoreMode::OnlinePg),
            supported_currencies: vec![
                StoreCurrencyInput { currency_code: "INR".into(), is_default: true },
                StoreCurrencyInput { currency_code: "USD".into(), is_default: false },
            ],
            supported_locales: vec!["en-IN".into(), "en-US".into()],
            ..Default::default()
        },
        1_100,
    ))
    .expect("create store");

    // 1. Unsupported locale rejected (`fr-FR`).
    let bad_loc = block_on(StoreDomainService::add_store_domain(
        &db,
        &sink,
        &ctx,
        AddStoreDomainInput {
            domain: "fr.example.com".into(),
            locale_code: Some("fr-FR".into()),
            ..Default::default()
        },
        1_110,
    ));
    assert!(matches!(
        bad_loc,
        Err(EngineError::Validation { code: "UNSUPPORTED_DOMAIN_LOCALE", .. })
    ));

    // 2. IDNA Punycode domain (`bücher.example` -> `xn--bcher-kva.example`).
    let idna_dom = block_on(StoreDomainService::add_store_domain(
        &db,
        &sink,
        &ctx,
        AddStoreDomainInput {
            domain: "bücher.example".into(),
            locale_code: Some("en-US".into()),
            currency_code: Some("USD".into()),
            ..Default::default()
        },
        1_120,
    ))
    .expect("add idna");
    assert_eq!(idna_dom.domain, "xn--bcher-kva.example");
    assert_eq!(idna_dom.punycode_domain, "xn--bcher-kva.example");

    // 3. Longest prefix routing on shared host (`shop.brand.in` `/` and `/us`), plus CNAME verification.
    let root_dom = block_on(StoreDomainService::add_store_domain(
        &db,
        &sink,
        &ctx,
        AddStoreDomainInput {
            domain: "shop.brand.in".into(),
            path_prefix: Some("/".into()),
            locale_code: Some("en-IN".into()),
            ..Default::default()
        },
        1_130,
    ))
    .expect("root dom");
    let us_dom = block_on(StoreDomainService::add_store_domain(
        &db,
        &sink,
        &ctx,
        AddStoreDomainInput {
            domain: "shop.brand.in".into(),
            path_prefix: Some("/us".into()),
            locale_code: Some("en-US".into()),
            currency_code: Some("USD".into()),
            ..Default::default()
        },
        1_140,
    ))
    .expect("us prefix dom");

    // Wrong CNAME fails even when TXT token matches!
    let bad_cname = block_on(StoreDomainService::verify_domain_dns_and_cname(
        &db,
        &sink,
        &ctx,
        &root_dom.id,
        std::slice::from_ref(&root_dom.verification_token),
        Some(&["evil.other.com".into()]),
        1_150,
    ))
    .expect("verify cname fail dto");
    assert_eq!(bad_cname.verification_status, DomainVerificationStatus::Failed);

    let ok_root = block_on(StoreDomainService::verify_domain_dns_and_cname(
        &db,
        &sink,
        &ctx,
        &root_dom.id,
        std::slice::from_ref(&root_dom.verification_token),
        Some(&[format!("{}.", root_dom.dns_cname_target)]),
        1_160,
    ))
    .expect("verify root");
    assert_eq!(ok_root.verification_status, DomainVerificationStatus::Verified);
    block_on(StoreDomainService::set_primary_store_domain(
        &db,
        &sink,
        &ctx,
        &root_dom.id,
        ok_root.version,
        1_165,
    ))
    .expect("set primary");
    block_on(StoreDomainService::verify_store_domain(
        &db,
        &sink,
        &ctx,
        &us_dom.id,
        std::slice::from_ref(&us_dom.verification_token),
        1_170,
    ))
    .expect("verify us prefix");

    // 4. Redirect service blocks open redirect & loop, allows prefix rewrite.
    let open_red = block_on(StoreRedirectService::create_redirect(
        &db,
        &sink,
        &ctx,
        CreateStoreRedirectInput {
            source_path: "/promo".into(),
            target_path: "https://phish.evil.com/steal".into(),
            redirect_code: 301,
            match_mode: Some(RedirectMatchMode::Exact),
            auto_generated: false,
        },
        &["shop.brand.in".into()],
        1_175,
    ));
    assert!(open_red.is_err());

    let loop_red = block_on(StoreRedirectService::create_redirect(
        &db,
        &sink,
        &ctx,
        CreateStoreRedirectInput {
            source_path: "/same".into(),
            target_path: "/same".into(),
            redirect_code: 301,
            match_mode: Some(RedirectMatchMode::Exact),
            auto_generated: false,
        },
        &[],
        1_176,
    ));
    assert!(matches!(
        loop_red,
        Err(EngineError::Validation { code: "REDIRECT_LOOP", .. })
    ));

    block_on(StoreRedirectService::create_redirect(
        &db,
        &sink,
        &ctx,
        CreateStoreRedirectInput {
            source_path: "/old-cat".into(),
            target_path: "/collections".into(),
            redirect_code: 308,
            match_mode: Some(RedirectMatchMode::Prefix),
            auto_generated: true,
        },
        &[],
        1_180,
    ))
    .expect("prefix redirect");

    // 5. Prefix resolution + hreflang + Geo-IP bot safety + rewrite check.
    let us_route = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput {
            raw_host: "shop.brand.in",
            request_path: "/us/old-cat/mens",
            strict_verified: true,
            now_ms: 1_200,
            ..Default::default()
        },
    ))
    .expect("us prefix route");
    assert_eq!(us_route.effective_path, "/old-cat/mens");
    assert_eq!(us_route.effective_currency_code, Some(CurrencyCode::USD));
    assert_eq!(us_route.effective_locale_code.as_deref(), Some("en-US"));
    let rw = us_route.rewrite.expect("matched prefix redirect");
    assert_eq!(rw.target_path, "/collections/mens");
    assert_eq!(rw.redirect_code, 308);
    assert!(us_route.hreflang_alternates.iter().any(|h| h.is_x_default));
    assert!(us_route.hreflang_alternates.iter().any(|h| h.hreflang == "en-US"));

    // Geo-IP flips human visitor on `/` to USD, while Googlebot skips Geo-IP!
    let human_geo = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput {
            raw_host: "shop.brand.in",
            request_path: "/kurta",
            cf_country_code: Some("US"),
            user_agent: Some("Mozilla/5.0"),
            strict_verified: true,
            now_ms: 1_210,
            ..Default::default()
        },
    ))
    .expect("human geo");
    assert!(human_geo.used_geo_ip);
    assert_eq!(human_geo.effective_currency_code, Some(CurrencyCode::USD));

    let bot_geo = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput {
            raw_host: "shop.brand.in",
            request_path: "/kurta",
            cf_country_code: Some("US"),
            user_agent: Some("Googlebot/2.1 (+http://www.google.com/bot.html)"),
            strict_verified: true,
            now_ms: 1_215,
            ..Default::default()
        },
    ))
    .expect("bot geo");
    assert!(!bot_geo.used_geo_ip);
    assert_eq!(bot_geo.effective_currency_code, Some(CurrencyCode::INR));

    // 6. Access gates: CIDR maintenance bypass, password HMAC unlock, closure, login, paused/halted.
    let sign_sec = SecretString::new("super_secret_hmac_key_32_bytes_long");
    let pw_sec = SecretString::new("preview99");
    let (s_hex, h_hex) = hash_gate_password(&pw_sec).expect("hash");
    assert!(verify_gate_password(&s_hex, &h_hex, &pw_sec));
    assert_eq!(store.store_mode, StoreMode::OnlinePg);
    let pol = block_on(StoreDomainService::upsert_store_policy(
        &db,
        &sink,
        &ctx,
        UpsertStorePolicyInput {
            is_maintenance_mode: Some(true),
            maintenance_message: Some(Some("Launching Soon".into())),
            maintenance_ip_allowlist: Some(vec!["203.0.113.0/24".into()]),
            password_gate_enabled: Some(true),
            new_gate_password: Some("preview99".into()),
            storefront_access_mode: Some(StorefrontAccessMode::LoginRequired),
            ..Default::default()
        },
        1_220,
    ))
    .expect("policy with maintenance + pw gate");

    let blocked_ip = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput {
            raw_host: "shop.brand.in",
            request_path: "/",
            client_ip: Some("198.51.100.7"),
            now_ms: 5_000,
            ..Default::default()
        },
    ))
    .expect("maint gate");
    assert!(matches!(blocked_ip.access_decision, EdgeAccessDecision::Maintenance { .. }));

    let pw_chall = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput {
            raw_host: "shop.brand.in",
            request_path: "/catalog",
            client_ip: Some("203.0.113.42"),
            now_ms: 5_000,
            ..Default::default()
        },
    ))
    .expect("pw challenge");
    assert_eq!(pw_chall.access_decision, EdgeAccessDecision::PasswordChallenge);

    let (_, _, gate_salt) = block_on(StoreDomainRepository::find_policy_with_gate_secrets(&db, &shop))
        .expect("load salt")
        .expect("policy row");
    let token =
        issue_gate_unlock_token(&sign_sec, &shop, gate_salt.as_deref().expect("salt"), 10)
            .expect("token");
    let after_pw = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput {
            raw_host: "shop.brand.in",
            request_path: "/catalog",
            client_ip: Some("203.0.113.42"),
            gate_unlock_token: Some(&token),
            unlock_signing_secret: Some(&sign_sec),
            now_ms: 5_000,
            ..Default::default()
        },
    ))
    .expect("unlocked hits login required");
    assert_eq!(after_pw.access_decision, EdgeAccessDecision::LoginRequired);

    // Scheduled closure -> TrafficBlocked -> Paused -> Halted subscription.
    let cur_v = block_on(StoreService::retrieve_store(&db, &ctx, &shop)).expect("store").version;
    let closed_store = block_on(StoreService::update_store_closure(
        &db,
        &sink,
        &ctx,
        UpdateStoreClosureInput {
            expected_version: cur_v,
            closed_from_ms: Some(4_000),
            closed_to_ms: Some(9_000),
            closure_note: Some("Diwali Break".into()),
        },
        1_250,
    ))
    .expect("closure window");
    let closed_view = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput { raw_host: "shop.brand.in", request_path: "/", now_ms: 5_000, ..Default::default() },
    ))
    .expect("closed view");
    assert!(matches!(closed_view.access_decision, EdgeAccessDecision::ScheduledClosure { .. }));

    block_on(StoreDomainService::upsert_store_policy(
        &db,
        &sink,
        &ctx,
        UpsertStorePolicyInput {
            expected_version: Some(pol.version),
            is_maintenance_mode: Some(false),
            storefront_access_mode: Some(StorefrontAccessMode::TrafficBlocked),
            ..Default::default()
        },
        1_255,
    ))
    .expect("traffic blocked");
    let tb_view = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput { raw_host: "shop.brand.in", request_path: "/", now_ms: 2_000, ..Default::default() },
    ))
    .expect("traffic blocked view");
    assert_eq!(tb_view.access_decision, EdgeAccessDecision::TrafficBlocked);

    let plat_ctx = RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin { user_id: UserId::new() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("plat");
    let paused_s = block_on(StoreService::update_operational_status(
        &db,
        &sink,
        &plat_ctx,
        UpdateStoreOperationalStatusInput {
            expected_version: closed_store.version,
            operational_status: StoreOperationalStatus::Paused,
        },
        1_260,
    ))
    .expect("pause store");
    let paused_view = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput { raw_host: "shop.brand.in", request_path: "/", now_ms: 5_000, ..Default::default() },
    ))
    .expect("paused view");
    assert_eq!(paused_view.access_decision, EdgeAccessDecision::StorePaused);

    block_on(StoreService::update_subscription(
        &db,
        &sink,
        &plat_ctx,
        UpdateStoreSubscriptionInput {
            target_shop_id: shop,
            expected_version: paused_s.version,
            subscription: SubscriptionState::Halted,
        },
        1_270,
    ))
    .expect("halt sub");
    let halted_view = block_on(StoreDomainService::resolve_edge_route(
        &db,
        EdgeRouteResolveInput { raw_host: "shop.brand.in", request_path: "/", now_ms: 5_000, ..Default::default() },
    ))
    .expect("halted view");
    assert_eq!(halted_view.access_decision, EdgeAccessDecision::StoreSuspended);
}
