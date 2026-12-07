//! Extended Authentication routes (`refresh`, `OTP` & `OAuth PKCE`) + shared auth helpers.

use crate::gateway::actor_helpers::extract_bearer_or_cookie;
use crate::gateway::auth_extractors::{MerchantAdminCtx, PublicRoute};
use crate::gateway::edge_guard::enforce_cookie_csrf_guard;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_auth::{
    verify_hs256_jwt, AuthJwtClaims, AuthModulePolicyConfig, AuthService, AuthSubjectKind,
    BeginOAuthInput, ConfigureOAuthProviderInput, ConfigureOtpProviderInput,
    CreateOtpChallengeInput, OAuthConfigService, OAuthProviderKind, OAuthService, OtpChannel,
    OtpService, OtpTargetKind, TenantScope, VerifiedOAuthClaimsInput, VerifyOtpChallengeInput,
};
use storeos_kernel::security::auth_tokens::PasswordKdfProfile;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, RequestContext, SecretString, ShopId, SubscriptionState,
};

pub fn auth_extra_router() -> Router<AppState> {
    Router::new()
        .route("/auth/token/refresh", post(refresh_token_full_handler))
        .route("/auth/otp/provider", post(configure_otp_provider_handler).get(list_otp_providers_handler))
        .route("/auth/{actor_type}/otp/send", post(send_otp_handler))
        .route("/auth/{actor_type}/otp/verify", post(verify_otp_handler))
        .route("/auth/oauth/provider", post(configure_oauth_provider_handler))
        .route("/auth/oauth/{provider}/start", post(oauth_start_handler))
        .route("/auth/oauth/{provider}/callback", post(oauth_callback_handler))
}

pub(crate) fn validate_actor(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_lowercase();
    if matches!(clean.as_str(), "customer" | "user" | "merchant" | "admin" | "vendor" | "rider" | "platform_admin") {
        Ok(clean)
    } else {
        Err(EngineError::Validation { code: "INVALID_ACTOR_TYPE", message: format!("Unsupported actor_type '{raw}'") })
    }
}

pub(crate) fn resolve_actor_scope(actor_type: &str, shop_id_opt: Option<&str>) -> Result<(TenantScope, ShopId), EngineError> {
    match actor_type {
        "customer" | "vendor" | "rider" => {
            let sid = shop_id_opt.ok_or_else(|| EngineError::Validation {
                code: "SHOP_ID_REQUIRED",
                message: "shop_id is required for tenant actor auth".to_string(),
            })?;
            let shop = ShopId::parse(sid)?;
            Ok((TenantScope::Shop(shop.clone()), shop))
        }
        _ => match shop_id_opt.filter(|s| !s.trim().is_empty()) {
            Some(sid) => {
                let shop = ShopId::parse(sid)?;
                Ok((TenantScope::Shop(shop.clone()), shop))
            }
            None => Ok((TenantScope::Global, ShopId::new())),
        },
    }
}

pub(crate) fn sys_ctx(shop: ShopId, job_name: &str) -> Result<RequestContext, EngineError> {
    RequestContext::try_new(
        shop.clone(),
        Actor::SystemJob { shop_id: Some(shop), job_name: job_name.to_string() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
}

pub(crate) fn auth_policy(kdf: PasswordKdfProfile) -> AuthModulePolicyConfig {
    AuthModulePolicyConfig { password_kdf: kdf, ..AuthModulePolicyConfig::default() }
}

pub(crate) fn extract_verified_caller(
    headers: &HeaderMap, method: &str, host: &str, jwt_secret: &SecretString, now_ms: i64, token_override: Option<String>,
) -> Result<(SecretString, AuthJwtClaims), EngineError> {
    let (raw_tok, from_cookie) = if let Some(t) = token_override.filter(|s| !s.trim().is_empty()) {
        (t, false)
    } else {
        extract_bearer_or_cookie(headers)
            .ok_or_else(|| EngineError::Unauthorized("Missing Bearer or session token".into()))?
    };
    let secret_tok = SecretString::new(raw_tok);
    let claims = verify_hs256_jwt(&secret_tok, jwt_secret, now_ms)?;
    if from_cookie {
        enforce_cookie_csrf_guard(method, headers, host, jwt_secret, &claims.actor_id, now_ms)?;
    }
    Ok((secret_tok, claims))
}

#[derive(Debug, Deserialize)]
struct RefreshTokenBody { pub token: Option<String>, pub shop_id: Option<String> }

async fn refresh_token_full_handler(
    State(state): State<AppState>, pub_route: PublicRoute, headers: HeaderMap, body: Option<Json<RefreshTokenBody>>,
) -> Response {
    let host = pub_route.edge.hostname;
    let tok_opt = body.as_ref().and_then(|b| b.0.token.clone());
    let shop_ov = body.and_then(|b| b.0.shop_id);
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let (tok_secret, claims) = extract_verified_caller(&headers, "POST", &host, &env.jwt_secret, env.now_ms(), tok_opt)?;
        let (scope, anchor) = match claims.shop_id {
            Some(sid) => (TenantScope::Shop(sid.clone()), sid),
            None => resolve_actor_scope(&claims.actor_type, shop_ov.as_deref())?,
        };
        let eff = env.effective_route().await?;
        let out = AuthService::refresh_token(
            env.store(), &sys_ctx(anchor, "auth_refresh")?, &auth_policy(eff.password_kdf), &scope,
            &tok_secret, &env.jwt_secret, env.now_ms(),
        ).await?;
        Ok(json!({ "token": out.token.map(|t| t.expose_secret().to_string()), "mfa_required": out.mfa_required, "verification_required": out.verification_required }))
    })).await
}

async fn configure_otp_provider_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<ConfigureOtpProviderInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let dto = OtpService::configure_otp_provider(env.store(), &env.event_sink, &admin.ctx, input, &env.webhook_secret, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_otp_providers_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let list = OtpService::list_otp_providers(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct SendOtpBody { pub shop_id: String, pub target_kind: OtpTargetKind, pub target_value: String, pub channel: OtpChannel, pub purpose: Option<String>, pub ttl_ms: Option<i64> }

async fn send_otp_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Path(actor_type): Path<String>, Json(body): Json<SendOtpBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let clean = validate_actor(&actor_type)?;
        let kind = match clean.as_str() { "customer" => AuthSubjectKind::Customer, "owner" => AuthSubjectKind::Owner, "packer" => AuthSubjectKind::Packer, _ => AuthSubjectKind::Staff };
        let out = OtpService::create_otp_challenge(
            env.store(), &env.event_sink, &sys_ctx(ShopId::parse(&body.shop_id)?, "auth_otp_send")?,
            CreateOtpChallengeInput { target_kind: body.target_kind, target_value: body.target_value, subject_kind: kind, purpose: body.purpose.unwrap_or_else(|| "login".into()), channel: body.channel, ttl_ms: body.ttl_ms },
            &env.webhook_secret, env.now_ms(),
        ).await?;
        Ok(json!({ "challenge_id": out.challenge_id, "target_kind": out.target_kind, "target_value": out.target_value, "channel": out.channel, "expires_at_ms": out.expires_at_ms, "sent": true }))
    })).await
}

#[derive(Debug, Deserialize)]
struct VerifyOtpBody { pub shop_id: String, pub target_kind: OtpTargetKind, pub target_value: String, pub purpose: Option<String>, pub otp_code: String }

async fn verify_otp_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Path(actor_type): Path<String>, Json(body): Json<VerifyOtpBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let clean = validate_actor(&actor_type)?;
        let kind = match clean.as_str() { "customer" => AuthSubjectKind::Customer, "owner" => AuthSubjectKind::Owner, "packer" => AuthSubjectKind::Packer, _ => AuthSubjectKind::Staff };
        let shop = ShopId::parse(&body.shop_id)?;
        let ctx = sys_ctx(shop.clone(), "auth_otp_verify")?;
        let eff = env.effective_route().await?;
        let verified = OtpService::verify_otp_challenge(
            env.store(), &env.event_sink, &ctx,
            VerifyOtpChallengeInput { target_kind: body.target_kind, target_value: body.target_value, subject_kind: kind, purpose: body.purpose.unwrap_or_else(|| "login".into()), otp_code: SecretString::new(body.otp_code) },
            &env.webhook_secret, env.now_ms(),
        ).await?;
        let issued = AuthService::issue_token_with_checks(
            env.store(), &ctx, &auth_policy(eff.password_kdf), &TenantScope::Shop(shop),
            &verified.auth_identity, &clean, "otp", &env.jwt_secret, None, env.now_ms(),
        ).await?;
        Ok(json!({ "challenge_id": verified.challenge_id, "auth_identity_id": verified.auth_identity.id, "token": issued.token.map(|t| t.expose_secret().to_string()), "mfa_required": issued.mfa_required, "mfa_challenge": issued.mfa_challenge }))
    })).await
}

async fn configure_oauth_provider_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<ConfigureOAuthProviderInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let dto = OAuthConfigService::configure_oauth_provider(env.store(), &env.event_sink, &admin.ctx, input, &env.webhook_secret, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct OAuthStartBody { pub shop_id: Option<String>, pub input: BeginOAuthInput }

async fn oauth_start_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Path(provider): Path<String>, Json(mut body): Json<OAuthStartBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        body.input.provider = OAuthProviderKind::parse(&provider)?;
        let (scope, _) = resolve_actor_scope("customer", body.shop_id.as_deref()).unwrap_or_else(|_| (TenantScope::Global, ShopId::new()));
        let out = OAuthService::begin_oauth_redirect(env.store(), &scope, body.input, env.now_ms()).await?;
        Ok(json!(out))
    })).await
}

#[derive(Debug, Deserialize)]
struct OAuthCallbackBody { pub shop_id: Option<String>, pub state_key: String, pub actor_type: Option<String>, pub claims: VerifiedOAuthClaimsInput }

async fn oauth_callback_handler(
    State(state): State<AppState>, pub_route: PublicRoute, Path(provider): Path<String>, Json(mut body): Json<OAuthCallbackBody>,
) -> Response {
    exec_json(&state, pub_route.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let kind = OAuthProviderKind::parse(&provider)?;
        body.claims.provider = kind;
        let clean_actor = validate_actor(body.actor_type.as_deref().unwrap_or("customer"))?;
        let (scope, anchor) = resolve_actor_scope(&clean_actor, body.shop_id.as_deref())?;
        let ctx = sys_ctx(anchor, "auth_oauth_callback")?;
        let now_ms = env.now_ms();
        let eff = env.effective_route().await?;
        let _ = OAuthService::consume_oauth_state(env.store(), &scope, kind, &body.state_key, now_ms).await?;
        let identity = OAuthService::complete_oauth_callback(env.store(), &env.event_sink, &ctx, body.claims, now_ms).await?;
        let issued = AuthService::issue_token_with_checks(
            env.store(), &ctx, &auth_policy(eff.password_kdf), &scope, &identity, &clean_actor, kind.as_str(), &env.jwt_secret, None, now_ms,
        ).await?;
        Ok(json!({ "auth_identity_id": identity.id, "token": issued.token.map(|t| t.expose_secret().to_string()), "mfa_required": issued.mfa_required }))
    })).await
}
