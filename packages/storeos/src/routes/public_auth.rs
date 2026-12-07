//! Public Health/Readiness & Dynamic-KDF Auth Surface (`/health`, `/ready`, `/auth/*`).

use crate::features::active_runtime_profile;
use crate::gateway::auth_extractors::PublicRoute;
use crate::gateway::envelope::{ApiError, ApiResponse};
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_auth::{
    verify_hs256_jwt, AuthModulePolicyConfig, AuthService, PasswordAuthService, TenantScope,
};
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, RequestContext, SecretString, ShopId, SubscriptionState,
};

pub fn public_auth_router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health_handler))
        .route("/ready", get(ready_handler))
        .route("/auth/{actor_type}/providers", get(list_providers_handler))
        .route(
            "/auth/{actor_type}/emailpass/register",
            post(register_emailpass_handler),
        )
        .route("/auth/{actor_type}/emailpass", post(login_emailpass_handler))
        .route("/auth/refresh", post(refresh_token_handler))
        .route("/auth/logout", post(logout_handler))
}

async fn health_handler(pub_route: PublicRoute) -> Response {
    ApiResponse::ok(
        pub_route.edge.request_id,
        json!({
            "status": "ok",
            "profile": active_runtime_profile(),
        }),
    )
}

async fn ready_handler(State(state): State<AppState>, pub_route: PublicRoute) -> Response {
    let req_id = pub_route.edge.request_id;
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let row = env.store().query_one_opt("SELECT 1 AS ok", vec![]).await?;
                let sw = env.effective_route().await?;
                Ok::<Value, EngineError>(json!({
                    "ready": row.is_some(),
                    "tier": sw.active_tier,
                    "outbox_mode": sw.outbox_mode,
                    "heavy_job_mode": sw.heavy_job_mode,
                }))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct AuthEmailPassPayload {
    pub email: String,
    pub password: String,
    pub shop_id: Option<String>,
    #[serde(default)]
    pub user_metadata: Map<String, Value>,
}

fn resolve_scope(shop_opt: Option<&str>) -> Result<(TenantScope, ShopId), EngineError> {
    match shop_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sid) => {
            let parsed = ShopId::parse(sid)?;
            Ok((TenantScope::Shop(parsed.clone()), parsed))
        }
        None => Ok((TenantScope::Global, ShopId::new())),
    }
}

fn validate_actor_type(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_lowercase();
    if matches!(clean.as_str(), "customer" | "user" | "rider") {
        Ok(clean)
    } else {
        Err(EngineError::Validation {
            code: "INVALID_ACTOR_TYPE",
            message: format!("Unsupported auth actor type '{raw}'"),
        })
    }
}

async fn list_providers_handler(
    State(state): State<AppState>,
    pub_route: PublicRoute,
    Path(actor_type): Path<String>,
) -> Response {
    let req_id = pub_route.edge.request_id;
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let clean = validate_actor_type(&actor_type)?;
                let eff = env.effective_route().await?;
                let policy = AuthModulePolicyConfig {
                    password_kdf: eff.password_kdf,
                    ..AuthModulePolicyConfig::default()
                };
                AuthService::list_auth_providers(
                    env.store(),
                    &ShopId::new(),
                    &policy,
                    &clean,
                    true,
                )
                .await
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(providers) => ApiResponse::ok(req_id, providers),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn register_emailpass_handler(
    State(state): State<AppState>,
    pub_route: PublicRoute,
    Path(actor_type): Path<String>,
    Json(body): Json<AuthEmailPassPayload>,
) -> Response {
    let req_id = pub_route.edge.request_id;
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let clean_actor = validate_actor_type(&actor_type)?;
                let (scope, anchor_shop) = resolve_scope(body.shop_id.as_deref())?;
                let eff = env.effective_route().await?;
                let policy = AuthModulePolicyConfig {
                    password_kdf: eff.password_kdf,
                    ..AuthModulePolicyConfig::default()
                };
                let sys_ctx = RequestContext::try_new(
                    anchor_shop.clone(),
                    Actor::SystemJob {
                        shop_id: Some(anchor_shop),
                        job_name: "auth_register".to_string(),
                    },
                    CurrencyCode::INR,
                    SubscriptionState::Active,
                )?;
                let now_ms = env.now_ms();
                let pw = SecretString::new(body.password);
                let identity = PasswordAuthService::register_emailpass(
                    env.store(),
                    &env.event_sink,
                    &sys_ctx,
                    &policy,
                    scope.clone(),
                    &body.email,
                    &pw,
                    body.user_metadata,
                    now_ms,
                )
                .await?;
                let issued = AuthService::issue_token_with_checks(
                    env.store(),
                    &sys_ctx,
                    &policy,
                    &scope,
                    &identity,
                    &clean_actor,
                    "emailpass",
                    &env.jwt_secret,
                    None,
                    now_ms,
                )
                .await?;
                Ok::<Value, EngineError>(json!({
                    "auth_identity_id": identity.id,
                    "token": issued.token.map(|t| t.expose_secret().to_string()),
                    "verification_required": issued.verification_required,
                }))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(val) => ApiResponse::created(req_id, val),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn login_emailpass_handler(
    State(state): State<AppState>,
    pub_route: PublicRoute,
    Path(actor_type): Path<String>,
    Json(body): Json<AuthEmailPassPayload>,
) -> Response {
    let req_id = pub_route.edge.request_id;
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let clean_actor = validate_actor_type(&actor_type)?;
                let (scope, anchor_shop) = resolve_scope(body.shop_id.as_deref())?;
                let eff = env.effective_route().await?;
                let policy = AuthModulePolicyConfig {
                    password_kdf: eff.password_kdf,
                    ..AuthModulePolicyConfig::default()
                };
                let sys_ctx = RequestContext::try_new(
                    anchor_shop.clone(),
                    Actor::SystemJob {
                        shop_id: Some(anchor_shop),
                        job_name: "auth_login".to_string(),
                    },
                    CurrencyCode::INR,
                    SubscriptionState::Active,
                )?;
                let now_ms = env.now_ms();
                let pw = SecretString::new(body.password);
                let issued = AuthService::authenticate_emailpass_with_checks(
                    env.store(),
                    &env.event_sink,
                    &sys_ctx,
                    &policy,
                    &scope,
                    &clean_actor,
                    &body.email,
                    &pw,
                    &env.jwt_secret,
                    now_ms,
                )
                .await?;
                Ok::<Value, EngineError>(json!({
                    "token": issued.token.map(|t| t.expose_secret().to_string()),
                    "mfa_required": issued.mfa_required,
                    "verification_required": issued.verification_required,
                }))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(val) => ApiResponse::ok(req_id, val),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct RefreshTokenInput {
    pub token: String,
}

async fn refresh_token_handler(
    State(state): State<AppState>,
    pub_route: PublicRoute,
    Json(body): Json<RefreshTokenInput>,
) -> Response {
    let req_id = pub_route.edge.request_id;
    let jwt_secret = state.jwt_secret().clone();
    let now_ms = pub_route.edge.now_ms;
    match verify_hs256_jwt(&SecretString::new(body.token), &jwt_secret, now_ms) {
        Ok(claims) => ApiResponse::with_status(
            StatusCode::OK,
            req_id,
            json!({ "actor_id": claims.actor_id, "actor_type": claims.actor_type, "exp": claims.exp }),
            None,
            false,
            false,
        ),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn logout_handler(pub_route: PublicRoute) -> Response {
    ApiResponse::ok(pub_route.edge.request_id, json!({ "logged_out": true }))
}
