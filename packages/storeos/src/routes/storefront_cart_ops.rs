//! Extended Storefront Cart mutations, Shipping Quoting, Promotions, Gift Cards, Recovery & Reorder routes.

use crate::gateway::actor_helpers::header_str;
use crate::gateway::auth_extractors::StorefrontCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use storeos_cart::inputs::{
    AddShippingMethodInput, ApplyCreditLineInput, UpdateCartInput, UpdateCartLineInput,
};
use storeos_cart::CartModuleService;
use storeos_fulfillment::models_logistics::ShippingQuoteRequest;
use storeos_fulfillment::service_quoting::FulfillmentQuotingService;
use storeos_gift_card::{GiftCardCryptoConfig, GiftCardService, VerifyGiftCardInput};
use storeos_kernel::types::{CartId, CartLineItemId, CurrencyCode, SecretString};
use storeos_promotion::service::PromotionService;
use storeos_promotion::PromotionEvalContext;

pub fn storefront_cart_ops_router() -> Router<AppState> {
    Router::new()
        .route("/store/carts/{id}", patch(update_cart_handler))
        .route("/store/carts/{id}/line-items/{line_id}", patch(update_line_handler).delete(delete_line_handler))
        .route("/store/carts/{id}/shipping-methods", post(add_shipping_method_handler))
        .route("/store/carts/{id}/shipping-options", post(quote_shipping_options_handler))
        .route("/store/carts/{id}/promotions", post(evaluate_cart_promos_handler))
        .route("/store/carts/{id}/gift-cards", post(verify_cart_gift_card_handler))
        .route("/store/carts/{id}/credits", post(apply_cart_credit_handler))
        .route("/store/carts/recover/{token}", get(inspect_recovery_handler).post(confirm_recovery_handler))
        .route("/store/carts/reorder/{token}", post(redeem_reorder_handler))
}

fn guest_session_header(headers: &HeaderMap) -> Option<String> {
    header_str(headers, "x-cart-session").map(ToString::to_string)
}

async fn update_cart_handler(
    State(state): State<AppState>, sf: StorefrontCtx, headers: HeaderMap,
    Path(id): Path<String>, Json(input): Json<UpdateCartInput>,
) -> Response {
    let guest_tok = guest_session_header(&headers);
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CartId::parse(&id)?;
        let cart = CartModuleService::update_cart(
            env.store(), &env.event_sink, &sf.ctx, &cid, input, &HashSet::new(), guest_tok.as_deref(), sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &cart, &["session_token_sha256"])
    })).await
}

async fn update_line_handler(
    State(state): State<AppState>, sf: StorefrontCtx, headers: HeaderMap,
    Path((id, line_id)): Path<(String, String)>, Json(input): Json<UpdateCartLineInput>,
) -> Response {
    let guest_tok = guest_session_header(&headers);
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CartId::parse(&id)?;
        let lid = CartLineItemId::parse(&line_id)?;
        let cart = CartModuleService::update_or_remove_line_item(
            env.store(), &env.event_sink, &sf.ctx, &cid, &lid, input, &HashMap::new(), guest_tok.as_deref(), sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &cart, &["session_token_sha256"])
    })).await
}

#[derive(Debug, Deserialize)]
struct DeleteLineQuery { pub expected_cart_version: i64 }

async fn delete_line_handler(
    State(state): State<AppState>, sf: StorefrontCtx, headers: HeaderMap,
    Path((id, line_id)): Path<(String, String)>, Query(q): Query<DeleteLineQuery>,
) -> Response {
    let guest_tok = guest_session_header(&headers);
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CartId::parse(&id)?;
        let lid = CartLineItemId::parse(&line_id)?;
        let input = UpdateCartLineInput { expected_cart_version: q.expected_cart_version, quantity: 0, ..Default::default() };
        let cart = CartModuleService::update_or_remove_line_item(
            env.store(), &env.event_sink, &sf.ctx, &cid, &lid, input, &HashMap::new(), guest_tok.as_deref(), sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &cart, &["session_token_sha256"])
    })).await
}

async fn add_shipping_method_handler(
    State(state): State<AppState>, sf: StorefrontCtx, headers: HeaderMap,
    Path(id): Path<String>, Json(input): Json<AddShippingMethodInput>,
) -> Response {
    let guest_tok = guest_session_header(&headers);
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CartId::parse(&id)?;
        let cart = CartModuleService::add_shipping_method(
            env.store(), &env.event_sink, &sf.ctx, &cid, input, guest_tok.as_deref(), sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &cart, &["session_token_sha256"])
    })).await
}

async fn quote_shipping_options_handler(
    State(state): State<AppState>, sf: StorefrontCtx,
    Path(_id): Path<String>, Json(req): Json<ShippingQuoteRequest>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = FulfillmentQuotingService::quote_shipping_for_cart(env.store(), &sf.ctx, &req, None).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}

async fn evaluate_cart_promos_handler(
    State(state): State<AppState>, sf: StorefrontCtx,
    Path(id): Path<String>, Json(mut eval_ctx): Json<PromotionEvalContext>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        eval_ctx.shop_id = sf.ctx.shop_id.to_string();
        eval_ctx.order_or_cart_id = id;
        let out = PromotionService::evaluate_cart_authoritative(
            env.store(), &sf.ctx, &eval_ctx, &HashMap::new(), None, env.webhook_secret.expose_secret().as_bytes(),
        ).await?;
        to_filtered_api_value(&sf.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct VerifyGiftCardBody { pub code: String, pub pin: Option<String>, pub currency_code: Option<CurrencyCode> }

async fn verify_cart_gift_card_handler(
    State(state): State<AppState>, sf: StorefrontCtx,
    Path(_id): Path<String>, Json(body): Json<VerifyGiftCardBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cfg = GiftCardCryptoConfig {
            hmac_pepper: env.webhook_secret.clone(),
            master_seal_key: env.jwt_secret.clone(),
            kdf_profile: Default::default(),
        };
        let quote = GiftCardService::verify_and_quote(
            env.store(), &sf.ctx, &cfg,
            VerifyGiftCardInput {
                code: SecretString::new(body.code),
                pin: body.pin.map(SecretString::new),
                currency_code: body.currency_code,
            },
            sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &quote, &[])
    })).await
}

async fn apply_cart_credit_handler(
    State(state): State<AppState>, sf: StorefrontCtx, headers: HeaderMap,
    Path(id): Path<String>, Json(input): Json<ApplyCreditLineInput>,
) -> Response {
    let guest_tok = guest_session_header(&headers);
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CartId::parse(&id)?;
        let cart = CartModuleService::apply_credit_line(
            env.store(), &env.event_sink, &sf.ctx, &cid, input, guest_tok.as_deref(), sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &cart, &["session_token_sha256"])
    })).await
}

async fn inspect_recovery_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(token): Path<String>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let dec = CartModuleService::inspect_recovery_link(env.store(), &sf.ctx, &token, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &dec, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct RestoreSessionBody { pub new_session_token: String, pub currency_code: Option<CurrencyCode> }

async fn confirm_recovery_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(token): Path<String>, Json(body): Json<RestoreSessionBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cart = CartModuleService::confirm_restore_recovery_link(
            env.store(), &env.event_sink, &sf.ctx, &token, &body.new_session_token, sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &cart, &["session_token_sha256"])
    })).await
}

async fn redeem_reorder_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(token): Path<String>, Json(body): Json<RestoreSessionBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cur = body.currency_code.unwrap_or(sf.ctx.default_currency);
        let cart = CartModuleService::redeem_reorder_link(
            env.store(), &env.event_sink, &sf.ctx, &token, &body.new_session_token, cur, sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &cart, &["session_token_sha256"])
    })).await
}
