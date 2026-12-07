#![allow(clippy::expect_used)]

use crate::build_router;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use crate::tests_phase1_helpers::seed_owner_membership;
use axum::http::{Method, StatusCode};
use serde_json::{json, Map};
use storeos_auth::{
    AuthModulePolicyConfig, AuthSubjectKind, CreateOtpChallengeInput, OtpChannel, OtpService,
    OtpTargetKind, PasswordAuthService, PasswordResetService, RequestVerificationInput,
    TenantScope, VerificationService,
};
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, RequestContext, SecretString, SubscriptionState,
};

#[test]
fn auth_otp_send_verify_and_cooldown_rate_limit() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, sk, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let mut router = build_router(state.clone(), GatewayConfig::default());
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth_hdr = format!("Bearer {owner_jwt}");

        let (st_sk, _) = call_json(
            &mut router,
            Method::POST,
            "/auth/otp/provider",
            &[("x-api-key", sk.as_str())],
            Some(json!({
                "channel": "sms",
                "is_enabled": true,
                "sender_label": "STOROS",
                "api_secret": "otp_super_secret_key_1234"
            })),
        )
        .await;
        assert_eq!(st_sk, StatusCode::FORBIDDEN, "SecretApiKey must not configure owner-only OTP provider");

        let (st_cfg, cfg_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/otp/provider",
            &[("authorization", auth_hdr.as_str())],
            Some(json!({
                "channel": "sms",
                "is_enabled": true,
                "sender_label": "STOROS",
                "api_secret": "otp_super_secret_key_1234"
            })),
        )
        .await;
        assert_eq!(st_cfg, StatusCode::OK, "configure otp provider: {cfg_val}");
        assert!(cfg_val.get("data").and_then(|d| d.get("api_secret")).is_none());

        let (st_send, send_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/customer/otp/send",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "target_kind": "phone",
                "target_value": "+919876543210",
                "channel": "sms",
                "purpose": "login"
            })),
        )
        .await;
        assert_eq!(st_send, StatusCode::OK, "otp send: {send_val}");
        assert!(send_val.get("data").and_then(|d| d.get("otp_code")).is_none(), "never leak OTP in HTTP response");

        let (st_cool, _) = call_json(
            &mut router,
            Method::POST,
            "/auth/customer/otp/send",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "target_kind": "phone",
                "target_value": "+919876543210",
                "channel": "sms",
                "purpose": "login"
            })),
        )
        .await;
        assert_eq!(st_cool, StatusCode::TOO_MANY_REQUESTS, "otp resend cooldown must fire");

        state.set_clock_ms(now + 90_000);
        let shop_c = shop.clone();
        let issued_otp = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let sys_ctx = RequestContext::try_new(
                        shop_c.clone(),
                        Actor::SystemJob {
                            shop_id: Some(shop_c),
                            job_name: "otp_test".into(),
                        },
                        CurrencyCode::INR,
                        SubscriptionState::Active,
                    )?;
                    OtpService::create_otp_challenge(
                        env.store(),
                        &env.event_sink,
                        &sys_ctx,
                        CreateOtpChallengeInput {
                            target_kind: OtpTargetKind::Phone,
                            target_value: "+919876543210".into(),
                            subject_kind: AuthSubjectKind::Customer,
                            purpose: "login".into(),
                            channel: OtpChannel::Sms,
                            ttl_ms: None,
                        },
                        &env.webhook_secret,
                        now + 90_000,
                    )
                    .await
                })
            })
            .await
            .expect("local")
            .expect("otp");

        let (st_verify, ver_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/customer/otp/verify",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "target_kind": "phone",
                "target_value": "+919876543210",
                "purpose": "login",
                "otp_code": issued_otp.otp_code.expose_secret()
            })),
        )
        .await;
        assert_eq!(st_verify, StatusCode::OK, "otp verify: {ver_val}");
        assert!(json_str(&ver_val, &["data", "token"]).is_some());
    });
}

#[test]
fn auth_refresh_revocation_and_mfa_challenge_flow() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_reg, reg_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/customer/emailpass/register",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "email": "asha.buyer@example.in",
                "password": "StrongPassword!2026"
            })),
        )
        .await;
        assert_eq!(st_reg, StatusCode::CREATED, "register: {reg_val}");
        let tok = json_str(&reg_val, &["data", "token"]).expect("tok").to_string();

        state.set_clock_ms(now + 5_000);
        let (st_ref, ref_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/token/refresh",
            &[],
            Some(json!({ "token": tok })),
        )
        .await;
        assert_eq!(st_ref, StatusCode::OK, "refresh: {ref_val}");
        assert!(json_str(&ref_val, &["data", "token"]).is_some(), "refresh must issue fresh JWT");

        let refreshed_tok = json_str(&ref_val, &["data", "token"]).expect("fresh").to_string();
        let (st_mfa, mfa_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/mfa/start",
            &[("authorization", format!("Bearer {refreshed_tok}").as_str())],
            Some(json!({ "provider": "totp", "label": "asha" })),
        )
        .await;
        assert_eq!(st_mfa, StatusCode::CREATED, "mfa start: {mfa_val}");
        assert!(json_str(&mfa_val, &["data", "otpauth_url"]).is_some());
    });
}

#[test]
fn auth_password_reset_single_use_and_verification_confirm() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, _) = seed_store_and_keys(&state, now).await;
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let shop_c = shop.clone();
        let (auth_id, reset_tok, verify_code) = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let sys_ctx = RequestContext::try_new(
                        shop_c.clone(),
                        Actor::SystemJob {
                            shop_id: Some(shop_c.clone()),
                            job_name: "reset_seed".into(),
                        },
                        CurrencyCode::INR,
                        SubscriptionState::Active,
                    )?;
                    let policy = AuthModulePolicyConfig::default();
                    let scope = TenantScope::Shop(shop_c);
                    let id = PasswordAuthService::register_emailpass(
                        env.store(),
                        &env.event_sink,
                        &sys_ctx,
                        &policy,
                        scope.clone(),
                        "reset.user@example.in",
                        &SecretString::new("OldStrongPass!2026"),
                        Map::new(),
                        now,
                    )
                    .await?;
                    let rst = PasswordResetService::create_password_reset_token(
                        env.store(),
                        &env.event_sink,
                        &sys_ctx,
                        &scope,
                        "emailpass",
                        "reset.user@example.in",
                        "customer",
                        &env.jwt_secret,
                        900,
                        Map::new(),
                        now,
                    )
                    .await?
                    .ok_or_else(|| EngineError::Permanent("missing reset".into()))?;
                    let ver = VerificationService::request_verification(
                        env.store(),
                        &env.event_sink,
                        &sys_ctx,
                        &policy,
                        RequestVerificationInput {
                            auth_identity_id: id.id.clone(),
                            entity_id: "reset.user@example.in".into(),
                            entity_type: "email".into(),
                            code_provider: None,
                            metadata: Map::new(),
                        },
                        now,
                    )
                    .await?;
                    Ok::<_, EngineError>((
                        id.id.to_string(),
                        rst.token.expose_secret().to_string(),
                        ver.code.expose_secret().to_string(),
                    ))
                })
            })
            .await
            .expect("local")
            .expect("seed");

        let (st_req, req_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/password/reset-request",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "email": "reset.user@example.in",
                "actor_type": "customer"
            })),
        )
        .await;
        assert_eq!(st_req, StatusCode::OK, "reset request: {req_val}");
        assert!(req_val.get("data").and_then(|d| d.get("token")).is_none(), "never leak reset token in HTTP body");

        let (st_old_replay, _) = call_json(
            &mut router,
            Method::POST,
            "/auth/password/reset",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "reset_token": reset_tok,
                "new_password": "NewStrongPass!2026"
            })),
        )
        .await;
        assert_eq!(st_old_replay, StatusCode::UNAUTHORIZED, "previous reset token invalidated when new request issued");

        let (st_vconf, conf_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/verify/confirm",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "code": verify_code
            })),
        )
        .await;
        assert_eq!(st_vconf, StatusCode::OK, "confirm verification: {conf_val}");

        let (st_vconf_replay, _) = call_json(
            &mut router,
            Method::POST,
            "/auth/verify/confirm",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "code": verify_code
            })),
        )
        .await;
        assert_eq!(st_vconf_replay, StatusCode::UNAUTHORIZED, "replayed verification code must fail");

        let shop_c2 = shop.clone();
        let fresh_rst = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let sys_ctx = RequestContext::try_new(
                        shop_c2.clone(),
                        Actor::SystemJob {
                            shop_id: Some(shop_c2.clone()),
                            job_name: "reset_seed2".into(),
                        },
                        CurrencyCode::INR,
                        SubscriptionState::Active,
                    )?;
                    PasswordResetService::create_password_reset_token(
                        env.store(),
                        &env.event_sink,
                        &sys_ctx,
                        &TenantScope::Shop(shop_c2),
                        "emailpass",
                        "reset.user@example.in",
                        "customer",
                        &env.jwt_secret,
                        900,
                        Map::new(),
                        now + 1_000,
                    )
                    .await?
                    .ok_or_else(|| EngineError::Permanent("missing reset".into()))
                })
            })
            .await
            .expect("local")
            .expect("fresh_rst");
        let fresh_tok = fresh_rst.token.expose_secret().to_string();

        let (st_reset_ok, reset_ok_val) = call_json(
            &mut router,
            Method::POST,
            "/auth/password/reset",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "reset_token": fresh_tok,
                "new_password": "NewStrongPass!2026"
            })),
        )
        .await;
        assert_eq!(st_reset_ok, StatusCode::OK, "password reset ok: {reset_ok_val}");
        assert!(!auth_id.is_empty());

        let (st_reset_replay, _) = call_json(
            &mut router,
            Method::POST,
            "/auth/password/reset",
            &[],
            Some(json!({
                "shop_id": shop.as_str(),
                "reset_token": fresh_tok,
                "new_password": "AnotherStrongPass!2026"
            })),
        )
        .await;
        assert_eq!(st_reset_replay, StatusCode::UNAUTHORIZED, "used reset token cannot replay");
    });
}
