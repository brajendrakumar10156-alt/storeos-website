//! Storefront Surface (`/store/*`): Context, Products, Collections, Carts, and Checkout Saga.

use crate::gateway::auth_extractors::StorefrontCtx;
use crate::gateway::envelope::{ApiError, ApiResponse};
use crate::gateway::idempotency::IdemRequestMeta;
use crate::routes::storefront_account::storefront_account_router;
use crate::sagas::checkout::{
    complete_cart_checkout_saga, CheckoutSagaInput, DefaultOfflineCheckoutPsp,
};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use storeos_cart::inputs::{AddCartLineInput, CreateCartInput};
use storeos_cart::CartModuleService;
use storeos_kernel::types::{CartId, EngineError, InventoryItemId, LocationId};
use storeos_order::models::OrderPaymentMode;
use storeos_store::{EdgeRouteResolveInput, StorefrontBootstrapService};

pub fn storefront_router() -> Router<AppState> {
    Router::new()
        .route("/store/context", get(context_handler))
        .route("/store/products", get(list_products_handler))
        .route("/store/collections", get(list_collections_handler))
        .route("/store/carts", post(create_cart_handler))
        .route("/store/carts/{id}", get(get_cart_handler))
        .route("/store/carts/{id}/line-items", post(add_line_item_handler))
        .route("/store/carts/{id}/complete", post(complete_cart_handler))
        .merge(storefront_account_router())
}

async fn context_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    let req_id = sf.edge.request_id.clone();
    let host = sf.edge.hostname.clone();
    let path = sf.edge.canonical_path.clone();
    let now_ms = sf.edge.now_ms;
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let req = EdgeRouteResolveInput {
                    raw_host: &host,
                    request_path: &path,
                    gate_unlock_token: None,
                    now_ms,
                    ..Default::default()
                };
                StorefrontBootstrapService::bootstrap_storefront(env.store(), req).await
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(dto) => ApiResponse::ok(req_id, dto),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn list_products_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Query(query): Query<crate::routes::storefront_catalog::StoreProductQuery>,
) -> Response {
    crate::routes::storefront_catalog::handle_store_product_search(state, sf, query).await
}

async fn list_collections_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    let req_id = sf.edge.request_id.clone();
    let shop_id = sf.ctx.shop_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let q = env
                    .store()
                    .query_all(
                        "SELECT id, title, handle FROM product_collections WHERE shop_id = ? AND deleted_at_ms IS NULL LIMIT 100",
                        vec![(&shop_id).into()],
                    )
                    .await?;
                Ok::<Value, EngineError>(json!(q.rows))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn create_cart_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Json(input): Json<CreateCartInput>,
) -> Response {
    let req_id = sf.edge.request_id.clone();
    let ctx = sf.ctx.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let now = env.now_ms();
                CartModuleService::create_cart(
                    env.store(),
                    &env.event_sink,
                    &ctx,
                    input,
                    &HashSet::new(),
                    now,
                )
                .await
            })
        })
        .await
        .and_then(|r| r);
    match res {
        Ok(cart) => ApiResponse::created(req_id, cart),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn get_cart_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let req_id = sf.edge.request_id.clone();
    let guest_tok = headers
        .get("x-cart-session")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let ctx = sf.ctx.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let cid = CartId::parse(&id)?;
                CartModuleService::retrieve_cart(env.store(), &ctx, &cid, guest_tok.as_deref())
                    .await
            })
        })
        .await
        .and_then(|r| r);
    match res {
        Ok(cart) => ApiResponse::ok(req_id, cart),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct AddLineItemHttpInput {
    pub expected_cart_version: i64,
    pub item: AddCartLineInput,
}

async fn add_line_item_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AddLineItemHttpInput>,
) -> Response {
    let req_id = sf.edge.request_id.clone();
    let guest_tok = headers
        .get("x-cart-session")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let ctx = sf.ctx.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let cid = CartId::parse(&id)?;
                CartModuleService::add_line_items(
                    env.store(),
                    &env.event_sink,
                    &ctx,
                    &cid,
                    body.expected_cart_version,
                    guest_tok.as_deref(),
                    vec![body.item],
                    env.now_ms(),
                )
                .await
            })
        })
        .await
        .and_then(|r| r);
    match res {
        Ok(cart) => ApiResponse::ok(req_id, cart),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct CompleteCartHttpInput {
    pub expected_cart_version: i64,
    pub payment_provider_id: Option<String>,
    pub payment_mode: Option<OrderPaymentMode>,
    pub guest_session_token: Option<String>,
    #[serde(default)]
    pub reservation_lines: Vec<(String, String, i64)>,
}

async fn complete_cart_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<CompleteCartHttpInput>,
) -> Response {
    let req_id = sf.edge.request_id.clone();
    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let shop_s = sf.ctx.shop_id.as_str().to_string();
    let meta = IdemRequestMeta::new("POST", &sf.edge.canonical_path, "", &sf.edge.body_bytes);
    let st_clone = state.clone();
    let ctx = sf.ctx.clone();
    let idem_eff = idem_key.clone().unwrap_or_else(|| req_id.clone());

    let res = state
        .with_idempotency(&shop_s, idem_key.as_deref(), &meta, move || {
            Box::pin(async move {
                let cart_id = CartId::parse(&id)?;
                let mut res_lines = Vec::with_capacity(body.reservation_lines.len());
                for (i_s, l_s, q) in body.reservation_lines {
                    res_lines.push((InventoryItemId::parse(&i_s)?, LocationId::parse(&l_s)?, q));
                }
                let saga_in = CheckoutSagaInput {
                    cart_id,
                    expected_cart_version: body.expected_cart_version,
                    payment_provider_id: body
                        .payment_provider_id
                        .unwrap_or_else(|| "razorpay".into()),
                    payment_mode: body.payment_mode.unwrap_or(OrderPaymentMode::Prepaid),
                    guest_session_token: body.guest_session_token,
                    reservation_lines: res_lines,
                    idempotency_key: idem_eff,
                };
                let group = st_clone
                    .try_run_local(move |env| {
                        Box::pin(async move {
                            let psp = DefaultOfflineCheckoutPsp;
                            Box::pin(complete_cart_checkout_saga(&env, &ctx, &psp, saga_in)).await
                        })
                    })
                    .await??;
                let val = serde_json::to_value(&group)
                    .map_err(|e| EngineError::Permanent(e.to_string()))?;
                Ok((StatusCode::CREATED, val))
            })
        })
        .await;

    match res {
        Ok((status, val, replayed)) => ApiResponse::with_replay_status(req_id, status, val, replayed),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
