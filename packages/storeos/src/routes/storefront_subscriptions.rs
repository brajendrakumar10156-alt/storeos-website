//! Storefront Subscriptions Routes (`surface-billing-ops`).

use crate::gateway::auth_extractors::StorefrontCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use storeos_kernel::types::{
    CustomerId, EngineError, PaymentId, RequestContext, SecretString, SubscriptionId,
    SubscriptionMandateId,
};
use storeos_subscription::{
    CancelSubscriptionInput, ConfirmInitialCheckoutInput, PauseSubscriptionInput,
    SubscribeCustomerInput, SubscriptionCryptoKeys, SubscriptionFilter, SubscriptionPlanFilter,
    SubscriptionService,
};

pub fn storefront_subscriptions_router() -> Router<AppState> {
    Router::new()
        .route("/store/subscriptions/plans", get(list_public_sub_plans_handler))
        .route("/store/subscriptions", get(list_my_subs_handler).post(subscribe_me_handler))
        .route("/store/subscriptions/{id}/confirm", post(confirm_my_sub_handler))
        .route("/store/subscriptions/{id}/pause", post(pause_my_sub_handler))
        .route("/store/subscriptions/{id}/resume", post(resume_my_sub_handler))
        .route("/store/subscriptions/{id}/skip", post(skip_my_sub_handler))
        .route("/store/subscriptions/{id}/cancel", post(cancel_my_sub_handler))
}

fn require_cust(ctx: &RequestContext) -> Result<CustomerId, EngineError> {
    ctx.actor.customer_id().cloned().ok_or_else(|| {
        EngineError::Unauthorized("Authenticated customer token required".into())
    })
}

fn sub_keys(env: &crate::state::LocalEnv) -> SubscriptionCryptoKeys {
    SubscriptionCryptoKeys {
        master_seal_key: env.webhook_secret.clone(),
        hmac_index_key: env.jwt_secret.clone(),
    }
}

#[derive(Debug, Default, Deserialize)]
struct SubPlansQuery { pub take: Option<u32>, pub skip: Option<u64> }

async fn list_public_sub_plans_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Query(q): Query<SubPlansQuery>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let filter = SubscriptionPlanFilter { active_only: Some(true), plan_kind: None, take: q.take, skip: q.skip.unwrap_or(0) };
        let res = SubscriptionService::list_plans(env.store(), &sf.ctx, &filter).await?;
        to_filtered_api_value(&sf.ctx, &res, &[])
    })).await
}

async fn list_my_subs_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let filter = SubscriptionFilter { customer_id: Some(cid), ..Default::default() };
        let res = SubscriptionService::list_subscriptions(env.store(), &sf.ctx, &filter).await?;
        to_filtered_api_value(&sf.ctx, &res, &[])
    })).await
}

async fn subscribe_me_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Json(mut input): Json<SubscribeCustomerInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        input.customer_id = Some(cid);
        let keys = sub_keys(&env);
        let out = SubscriptionService::subscribe_customer(env.store(), &env.event_sink, &sf.ctx, &keys, input, "SUB", sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct ConfirmSubBody {
    pub expected_version: i64,
    pub portal_client_secret: Option<String>,
    pub mandate_id: Option<SubscriptionMandateId>,
    pub payment_id: Option<PaymentId>,
    pub provider_payment_ref: Option<String>,
}

async fn confirm_my_sub_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>, Json(body): Json<ConfirmSubBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let sid = SubscriptionId::parse(&id)?;
        let cur = SubscriptionService::retrieve_subscription(env.store(), &sf.ctx, &sid).await?;
        if cur.customer_id != cid { return Err(EngineError::NotFound { entity: "subscription".into(), id }); }
        let keys = sub_keys(&env);
        let out = SubscriptionService::confirm_initial_checkout(
            env.store(), &env.event_sink, &sf.ctx, &keys, &sid,
            ConfirmInitialCheckoutInput {
                expected_version: body.expected_version,
                portal_client_secret: body.portal_client_secret.map(SecretString::new),
                mandate_id: body.mandate_id,
                payment_id: body.payment_id,
                provider_payment_ref: body.provider_payment_ref,
            },
            sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}

async fn pause_my_sub_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>, Json(input): Json<PauseSubscriptionInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let sid = SubscriptionId::parse(&id)?;
        let cur = SubscriptionService::retrieve_subscription(env.store(), &sf.ctx, &sid).await?;
        if cur.customer_id != cid { return Err(EngineError::NotFound { entity: "subscription".into(), id }); }
        let out = SubscriptionService::pause_subscription(env.store(), &env.event_sink, &sf.ctx, &sid, input, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct VerBody { pub expected_version: i64 }

async fn resume_my_sub_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>, Json(body): Json<VerBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let sid = SubscriptionId::parse(&id)?;
        let cur = SubscriptionService::retrieve_subscription(env.store(), &sf.ctx, &sid).await?;
        if cur.customer_id != cid { return Err(EngineError::NotFound { entity: "subscription".into(), id }); }
        let out = SubscriptionService::resume_subscription(env.store(), &env.event_sink, &sf.ctx, &sid, body.expected_version, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}

async fn skip_my_sub_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>, Json(body): Json<VerBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let sid = SubscriptionId::parse(&id)?;
        let cur = SubscriptionService::retrieve_subscription(env.store(), &sf.ctx, &sid).await?;
        if cur.customer_id != cid { return Err(EngineError::NotFound { entity: "subscription".into(), id }); }
        let out = SubscriptionService::skip_next_cycle(env.store(), &env.event_sink, &sf.ctx, &sid, body.expected_version, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}

async fn cancel_my_sub_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>, Json(input): Json<CancelSubscriptionInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let sid = SubscriptionId::parse(&id)?;
        let cur = SubscriptionService::retrieve_subscription(env.store(), &sf.ctx, &sid).await?;
        if cur.customer_id != cid { return Err(EngineError::NotFound { entity: "subscription".into(), id }); }
        let out = SubscriptionService::cancel_subscription(env.store(), &env.event_sink, &sf.ctx, &sid, input, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}
