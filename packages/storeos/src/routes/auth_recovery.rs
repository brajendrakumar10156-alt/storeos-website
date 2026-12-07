//! MFA TOTP enrollment/challenge/disable/recovery, Password Reset, and Verification routes.

use crate::adapters::lock_store::OwnedLocalLockStore;
use crate::gateway::auth_extractors::PublicRoute;
use crate::routes::auth_extra::{
    auth_policy, extract_verified_caller, resolve_actor_scope, sys_ctx, validate_actor,
};
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::rc::Rc;
use storeos_auth::{
    AuthService, DisableMfaInput, MfaService, PasswordResetService, RequestVerificationInput,
    StartMfaInput, TenantScope, VerificationService,
};
use storeos_kernel::types::{AuthIdentityId, AuthMfaFactorId, SecretString, ShopId};

pub fn auth_recovery_router() -> Router<AppState> {
    Router::new()
        .route("/auth/mfa/start", post(mfa_start_handler))
        .route("/auth/mfa/verify-setup", post(mfa_verify_setup_handler))
        .route("/auth/mfa/recovery-codes", post(mfa_recovery_codes_handler))
        .route("/auth/mfa/challenge/verify", post(mfa_challenge_verify_handler))
        .route("/auth/mfa/disable", post(mfa_disable_handler))
        .route("/auth/password/reset-request", post(password_reset_request_handler))
        .route("/auth/password/reset", post(password_reset_complete_handler))
        .route("/auth/verify/request", post(verify_request_handler))
        .route("/auth/verify/confirm", post(verify_confirm_handler))
}

#[derive(Debug, Deserialize)]
struct MfaStartBody { pub provider: String, pub label: Option<String>, pub issuer: Option<String>, #[serde(default)] pub metadata: Map<String, Value> }

async fn mfa_start_handler(
    State(state): State<AppState>, pub_route: PublicRoute, headers: HeaderMap, Json(body): Json<MfaStartBody>,
) -> Response {
    let host = pub_route.edge.hostname;
    exec_json(&state, pub_route.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let (_, claims) = extract_verified_caller(&headers, "POST", &host, &env.jwt_secret, env.now_ms(), None)?;
        let ctx = sys_ctx(claims.shop_id.unwrap_or_else(ShopId::new), "auth_mfa_start")?;
        let eff = env.effective_route().await?;
        let started = MfaService::start_mfa_enrollment(
            env.store(), &env.event_sink, &ctx, &auth_policy(eff.password_kdf),
            StartMfaInput { auth_identity_id: claims.auth_identity_id, provider: body.provider, label: body.label, issuer: body.issuer, metadata: body.metadata },
            &env.webhook_secret, env.now_ms(),
        ).await?;
        Ok(json!({ "mfa_factor": started.mfa_factor, "secret": started.secret.expose_secret(), "otpauth_url": started.otpauth_url.expose_secret() }))
    })).await
}

#[derive(Debug, Deserialize)]
struct MfaVerifySetupBody { pub factor_id: String, pub code: String }

async fn mfa_verify_setup_handler(
    State(state): State<AppState>, pub_route: PublicRoute, headers: HeaderMap, Json(body): Json<MfaVerifySetupBody>,
) -> Response {
    let host = pub_route.edge.hostname;
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let (_, claims) = extract_verified_caller(&headers, "POST", &host, &env.jwt_secret, env.now_ms(), None)?;
        let factor_id = AuthMfaFactorId::parse(&body.factor_id)?;
        let ctx = sys_ctx(claims.shop_id.unwrap_or_else(ShopId::new), "auth_mfa_verify_setup")?;
        let eff = env.effective_route().await?;
        let dto = MfaService::verify_mfa_setup(
            env.store(), &env.event_sink, &ctx, &auth_policy(eff.password_kdf),
            &factor_id, &claims.auth_identity_id, &SecretString::new(body.code), &env.webhook_secret, env.now_ms(),
        ).await?;
        Ok(json!(dto))
    })).await
}

#[derive(Debug, Deserialize)]
struct RecoveryCodesBody { pub count: Option<u32> }

async fn mfa_recovery_codes_handler(
    State(state): State<AppState>, pub_route: PublicRoute, headers: HeaderMap, body: Option<Json<RecoveryCodesBody>>,
) -> Response {
    let host = pub_route.edge.hostname;
    let count = body.and_then(|b| b.0.count);
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let (_, claims) = extract_verified_caller(&headers, "POST", &host, &env.jwt_secret, env.now_ms(), None)?;
        let ctx = sys_ctx(claims.shop_id.unwrap_or_else(ShopId::new), "auth_mfa_recovery")?;
        let eff = env.effective_route().await?;
        let codes = MfaService::generate_recovery_codes(
            env.store(), &env.event_sink, &ctx, &auth_policy(eff.password_kdf), &claims.auth_identity_id, count, env.now_ms(),
        ).await?;
        let revealed: Vec<&str> = codes.iter().map(|c| c.expose_secret()).collect();
        Ok(json!({ "recovery_codes": revealed }))
    })).await
}

#[derive(Debug, Deserialize)]
struct MfaChallengeVerifyBody { pub challenge_id: String, pub method: String, pub code: String }

async fn mfa_challenge_verify_handler(
    State(state): State<AppState>, pub_route: PublicRoute, headers: HeaderMap, Json(body): Json<MfaChallengeVerifyBody>,
) -> Response {
    let host = pub_route.edge.hostname;
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let (tok_sec, claims) = extract_verified_caller(&headers, "POST", &host, &env.jwt_secret, env.now_ms(), None)?;
        let (scope, anchor) = match claims.shop_id { Some(sid) => (TenantScope::Shop(sid.clone()), sid), None => (TenantScope::Global, ShopId::new()) };
        let ctx = sys_ctx(anchor, "auth_mfa_challenge")?;
        let eff = env.effective_route().await?;
        let rl = OwnedLocalLockStore(Rc::clone(&env));
        let new_jwt = AuthService::verify_mfa_challenge_and_issue_token(
            env.store(), &env.event_sink, &rl, &ctx, &auth_policy(eff.password_kdf), &scope,
            &tok_sec, &env.jwt_secret, &env.webhook_secret, &body.challenge_id, &body.method, &SecretString::new(body.code), env.now_ms(),
        ).await?;
        Ok(json!({ "token": new_jwt.expose_secret() }))
    })).await
}

#[derive(Debug, Deserialize)]
struct MfaDisableBody { pub factor_id: String, pub method: Option<String>, pub code: Option<String> }

async fn mfa_disable_handler(
    State(state): State<AppState>, pub_route: PublicRoute, headers: HeaderMap, Json(body): Json<MfaDisableBody>,
) -> Response {
    let host = pub_route.edge.hostname;
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let (_, claims) = extract_verified_caller(&headers, "POST", &host, &env.jwt_secret, env.now_ms(), None)?;
        let factor_id = AuthMfaFactorId::parse(&body.factor_id)?;
        let ctx = sys_ctx(claims.shop_id.unwrap_or_else(ShopId::new), "auth_mfa_disable")?;
        let eff = env.effective_route().await?;
        let dto = MfaService::disable_factor(
            env.store(), &env.event_sink, &ctx, &auth_policy(eff.password_kdf),
            DisableMfaInput { factor_id, auth_identity_id: claims.auth_identity_id, method: body.method, code: body.code.map(SecretString::new) },
            &env.webhook_secret, env.now_ms(),
        ).await?;
        Ok(json!(dto))
    })).await
}

#[derive(Debug, Deserialize)]
struct ResetReqBody { pub shop_id: Option<String>, pub email: String, pub actor_type: Option<String> }

async fn password_reset_request_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Json(body): Json<ResetReqBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let actor = validate_actor(body.actor_type.as_deref().unwrap_or("customer"))?;
        let (scope, anchor) = resolve_actor_scope(&actor, body.shop_id.as_deref())?;
        let _ = PasswordResetService::create_password_reset_token(
            env.store(), &env.event_sink, &sys_ctx(anchor, "auth_reset_req")?, &scope, "emailpass",
            &body.email, &actor, &env.jwt_secret, 900, Map::new(), env.now_ms(),
        ).await?;
        Ok(json!({ "requested": true }))
    })).await
}

#[derive(Debug, Deserialize)]
struct ResetCompleteBody { pub shop_id: Option<String>, pub reset_token: String, pub new_password: String, pub actor_type: Option<String> }

async fn password_reset_complete_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Json(body): Json<ResetCompleteBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let actor = validate_actor(body.actor_type.as_deref().unwrap_or("customer"))?;
        let (scope, anchor) = resolve_actor_scope(&actor, body.shop_id.as_deref())?;
        let eff = env.effective_route().await?;
        let id = PasswordResetService::complete_password_reset(
            env.store(), &env.event_sink, &sys_ctx(anchor, "auth_reset_complete")?, &auth_policy(eff.password_kdf), &scope,
            &SecretString::new(body.reset_token), &env.jwt_secret, "emailpass", &SecretString::new(body.new_password), env.now_ms(),
        ).await?;
        Ok(json!({ "auth_identity_id": id.id, "password_reset": true }))
    })).await
}

#[derive(Debug, Deserialize)]
struct VerifyReqBody { pub shop_id: Option<String>, pub input: Option<RequestVerificationInput>, pub auth_identity_id: Option<String>, pub entity_id: Option<String>, pub entity_type: Option<String> }

async fn verify_request_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Json(body): Json<VerifyReqBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let shop = body.shop_id.as_deref().filter(|s| !s.trim().is_empty()).map(ShopId::parse).transpose()?.unwrap_or_else(ShopId::new);
        let eff = env.effective_route().await?;
        let req = match body.input {
            Some(i) => i,
            None => RequestVerificationInput {
                auth_identity_id: AuthIdentityId::parse(body.auth_identity_id.as_deref().unwrap_or(""))?,
                entity_id: body.entity_id.unwrap_or_default(),
                entity_type: body.entity_type.unwrap_or_else(|| "email".into()),
                code_provider: None,
                metadata: Map::new(),
            },
        };
        let out = VerificationService::request_verification(env.store(), &env.event_sink, &sys_ctx(shop, "auth_verify_req")?, &auth_policy(eff.password_kdf), req, env.now_ms()).await?;
        Ok(json!({ "verification": out.verification, "expires_at_ms": out.expires_at_ms, "sent": true }))
    })).await
}

#[derive(Debug, Deserialize)]
struct VerifyConfirmBody { pub shop_id: Option<String>, pub code: String, pub code_provider: Option<String> }

async fn verify_confirm_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Json(body): Json<VerifyConfirmBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let shop = body.shop_id.as_deref().filter(|s| !s.trim().is_empty()).map(ShopId::parse).transpose()?.unwrap_or_else(ShopId::new);
        let verified = VerificationService::confirm_verification(
            env.store(), &env.event_sink, &sys_ctx(shop, "auth_verify_confirm")?, None,
            &SecretString::new(body.code), body.code_provider.as_deref(), env.now_ms(),
        ).await?;
        Ok(json!(verified))
    })).await
}
