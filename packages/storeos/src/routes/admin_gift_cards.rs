//! Admin Gift Card Management Routes (`surface-commerce`).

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
use serde_json::json;
use storeos_gift_card::{
    ClaimGiftCardToWalletInput, CreateGiftCardBatchInput, GiftCardCryptoConfig, GiftCardService,
    IssueGiftCardInput, RefundToGiftCardInput, TopUpGiftCardInput, UpdateGiftCardPolicyInput,
    UpsertGiftCardDesignInput,
};
use storeos_kernel::types::{GiftCardId, OrderId, ReturnId};

const GC_REDACT: &[&str] = &["code_hash", "pin_hash"];

pub fn admin_gift_cards_router() -> Router<AppState> {
    Router::new()
        .route("/admin/gift-cards/policy", get(get_gc_policy_handler).put(update_gc_policy_handler))
        .route("/admin/gift-cards/designs", get(list_gc_designs_handler).post(upsert_gc_design_handler))
        .route("/admin/gift-cards", get(list_gift_cards_handler).post(issue_gift_cards_handler))
        .route("/admin/gift-cards/batches", post(create_gc_batch_handler))
        .route("/admin/gift-cards/sweep-holds", post(sweep_gc_holds_handler))
        .route("/admin/gift-cards/{id}/transactions", get(list_gc_tx_handler))
        .route("/admin/gift-cards/{id}/top-up", post(top_up_gc_handler))
        .route("/admin/gift-cards/{id}/deactivate", post(deactivate_gc_handler))
        .route("/admin/gift-cards/{id}/refund", post(refund_gc_handler))
        .route("/admin/gift-cards/claim-store-credit", post(claim_gc_wallet_handler))
}

fn gc_cfg(env: &crate::state::LocalEnv) -> GiftCardCryptoConfig {
    GiftCardCryptoConfig {
        hmac_pepper: env.webhook_secret.clone(),
        master_seal_key: env.jwt_secret.clone(),
        kdf_profile: Default::default(),
    }
}

async fn get_gc_policy_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let p = GiftCardService::get_policy(env.store(), &admin.ctx, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &p, GC_REDACT)
    })).await
}

async fn update_gc_policy_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpdateGiftCardPolicyInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let p = GiftCardService::update_policy(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &p, GC_REDACT)
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct ActiveOnlyQ { pub active_only: Option<bool> }
async fn list_gc_designs_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ActiveOnlyQ>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let list = GiftCardService::list_designs(env.store(), &admin.ctx, q.active_only.unwrap_or(false)).await?;
        to_filtered_api_value(&admin.ctx, &list, GC_REDACT)
    })).await
}

async fn upsert_gc_design_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertGiftCardDesignInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let d = GiftCardService::upsert_design(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &d, GC_REDACT)
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct LimitOffQ { pub limit: Option<i64>, pub offset: Option<i64> }
async fn list_gift_cards_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<LimitOffQ>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let list = GiftCardService::list_cards(
            env.store(), &admin.ctx, q.limit.unwrap_or(50).clamp(1, 200), q.offset.unwrap_or(0).max(0),
        ).await?;
        to_filtered_api_value(&admin.ctx, &list, GC_REDACT)
    })).await
}

async fn issue_gift_cards_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<IssueGiftCardInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let cfg = gc_cfg(&env);
        let cards = GiftCardService::issue_gift_cards(env.store(), &env.event_sink, &admin.ctx, &cfg, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &cards, GC_REDACT)
    })).await
}

async fn create_gc_batch_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateGiftCardBatchInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let cfg = gc_cfg(&env);
        let out = GiftCardService::create_batch(env.store(), &env.event_sink, &admin.ctx, &cfg, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, GC_REDACT)
    })).await
}

async fn sweep_gc_holds_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let n = GiftCardService::sweep_expired_holds(env.store(), &env.event_sink, &admin.ctx, env.now_ms()).await?;
        Ok(json!({ "swept": n }))
    })).await
}

async fn list_gc_tx_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let gcid = GiftCardId::parse(&id)?;
        let list = GiftCardService::list_transactions(env.store(), &admin.ctx, &gcid, 100).await?;
        to_filtered_api_value(&admin.ctx, &list, GC_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct TopUpGcBody { pub amount_minor: i64, pub reason: String, pub idempotency_key: String }
async fn top_up_gc_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<TopUpGcBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let c = GiftCardService::top_up_gift_card(env.store(), &env.event_sink, &admin.ctx, TopUpGiftCardInput {
            gift_card_id: GiftCardId::parse(&id)?, amount_minor: b.amount_minor, reason: b.reason, idempotency_key: b.idempotency_key,
        }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &c, GC_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct DeactivateGcBody { pub reason: String }
async fn deactivate_gc_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<DeactivateGcBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let gcid = GiftCardId::parse(&id)?;
        let c = GiftCardService::deactivate_gift_card(env.store(), &env.event_sink, &admin.ctx, &gcid, &b.reason, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &c, GC_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct RefundGcBody { pub order_id: OrderId, pub return_id: Option<ReturnId>, pub amount_minor: i64, pub reason: String, pub idempotency_key: String }
async fn refund_gc_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<RefundGcBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let c = GiftCardService::refund_to_gift_card(env.store(), &env.event_sink, &admin.ctx, RefundToGiftCardInput {
            gift_card_id: GiftCardId::parse(&id)?, order_id: b.order_id, return_id: b.return_id,
            amount_minor: b.amount_minor, reason: b.reason, idempotency_key: b.idempotency_key,
        }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &c, GC_REDACT)
    })).await
}

async fn claim_gc_wallet_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<ClaimGiftCardToWalletInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cfg = gc_cfg(&env);
        let c = GiftCardService::claim_gift_card_to_store_credit(env.store(), &env.event_sink, &admin.ctx, &cfg, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &c, GC_REDACT)
    })).await
}
