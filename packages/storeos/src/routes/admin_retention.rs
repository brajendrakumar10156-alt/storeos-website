//! Admin Retention Routes: Loyalty (`surface-commerce`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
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
    CurrencyCode, CustomerId, EngineError, LoyaltyAccountId, LoyaltyProgramId,
};
use storeos_loyalty::repository::LoyaltyRepository;
use storeos_loyalty::{
    AdjustLoyaltyPointsInput, LoyaltyService, SaveLoyaltyProgramInput, SaveLoyaltyRewardInput,
    SaveLoyaltyRuleInput, SaveLoyaltyTierInput,
};

pub fn admin_retention_router() -> Router<AppState> {
    Router::new()
        .route("/admin/loyalty/program", get(get_loyalty_prog_handler).put(save_loyalty_prog_handler))
        .route("/admin/loyalty/tiers", get(list_loyalty_tiers_handler).post(save_loyalty_tier_handler))
        .route("/admin/loyalty/rules", get(list_loyalty_rules_handler).post(save_loyalty_rule_handler))
        .route("/admin/loyalty/rewards", get(list_loyalty_rewards_handler).post(save_loyalty_reward_handler))
        .route("/admin/loyalty/adjust", post(adjust_loyalty_points_handler))
        .route("/admin/loyalty/customers/{id}/summary", get(get_loyalty_summary_handler))
        .route("/admin/loyalty/accounts/{id}/transactions", get(list_loyalty_tx_handler))
}

#[derive(Debug, Default, Deserialize)]
struct ProgQ { pub currency_code: Option<CurrencyCode>, pub program_id: Option<LoyaltyProgramId> }

async fn get_loyalty_prog_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ProgQ>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let p = LoyaltyService::get_default_program(env.store(), &admin.ctx, q.currency_code.unwrap_or(CurrencyCode::INR)).await?;
        to_filtered_api_value(&admin.ctx, &p, &[])
    })).await
}

async fn save_loyalty_prog_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<SaveLoyaltyProgramInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let p = LoyaltyService::save_program(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &p, &[])
    })).await
}

async fn resolve_prog_id(env: &crate::state::LocalEnv, ctx: &storeos_kernel::types::RequestContext, q: ProgQ) -> Result<LoyaltyProgramId, EngineError> {
    if let Some(id) = q.program_id { return Ok(id); }
    LoyaltyService::get_default_program(env.store(), ctx, q.currency_code.unwrap_or(CurrencyCode::INR)).await?
        .map(|p| p.id)
        .ok_or_else(|| EngineError::NotFound { entity: "loyalty_program".into(), id: "default".into() })
}

async fn list_loyalty_tiers_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ProgQ>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pid = resolve_prog_id(&env, &admin.ctx, q).await?;
        let tiers = LoyaltyService::list_tiers(env.store(), &admin.ctx, &pid).await?;
        to_filtered_api_value(&admin.ctx, &tiers, &[])
    })).await
}

async fn save_loyalty_tier_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<SaveLoyaltyTierInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let t = LoyaltyService::save_tier(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &t, &[])
    })).await
}

async fn list_loyalty_rules_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ProgQ>) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("loyalty_program", "read")?;
        let pid = resolve_prog_id(&env, &admin.ctx, q).await?;
        let rules = LoyaltyRepository::list_active_rules(env.store(), &admin.ctx.shop_id, &pid).await?;
        to_filtered_api_value(&admin.ctx, &rules, &[])
    })).await
}

async fn save_loyalty_rule_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<SaveLoyaltyRuleInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let r = LoyaltyService::save_rule(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &r, &[])
    })).await
}

async fn list_loyalty_rewards_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ProgQ>) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("loyalty_program", "read")?;
        let pid = resolve_prog_id(&env, &admin.ctx, q).await?;
        let rewards = LoyaltyRepository::list_rewards(env.store(), &admin.ctx.shop_id, &pid).await?;
        to_filtered_api_value(&admin.ctx, &rewards, &[])
    })).await
}

async fn save_loyalty_reward_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<SaveLoyaltyRewardInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let r = LoyaltyService::save_reward(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &r, &[])
    })).await
}

async fn adjust_loyalty_points_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<AdjustLoyaltyPointsInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let acct = LoyaltyService::adjust_points_manual(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &acct, &[])
    })).await
}

async fn get_loyalty_summary_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<ProgQ>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let out = LoyaltyService::get_loyalty_summary(
            env.store(), &admin.ctx, q.program_id.as_ref(), &cid, q.currency_code.unwrap_or(CurrencyCode::INR), env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn list_loyalty_tx_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let aid = LoyaltyAccountId::parse(&id)?;
        let list = LoyaltyService::list_transactions(env.store(), &admin.ctx, &aid, 100).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}
