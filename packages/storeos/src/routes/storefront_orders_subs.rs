//! Extended Storefront Customer Profile/Addresses/Wishlist & Orders routes (`surface-commerce`).

use crate::gateway::auth_extractors::StorefrontCtx;
use crate::gateway::envelope::{mask_cross_tenant_error, to_filtered_api_value};
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_customer::{
    CustomerPiiKeys, CustomerService, UpdateSelfProfileInput, UpsertAddressInput, WishlistItemInput,
};
use storeos_kernel::types::{
    CustomerAddressId, CustomerId, EngineError, OrderId, ProductId, RequestContext, SecretString,
    VariantId,
};
use storeos_order::inputs::{GuestOrderLookupInput, OrderListFilter, RequestReturnInput};
use storeos_order::OrderModuleService;

pub fn storefront_orders_subs_router() -> Router<AppState> {
    Router::new()
        .route("/store/customers/me", patch(patch_me_handler))
        .route("/store/customers/me/addresses", get(list_my_addresses_handler).post(upsert_my_address_handler))
        .route("/store/customers/me/addresses/{addr_id}", delete(delete_my_address_handler))
        .route("/store/customers/me/wishlist", get(list_wishlist_handler).post(add_wishlist_handler))
        .route("/store/orders", get(list_my_orders_handler))
        .route("/store/orders/guest-lookup", post(guest_order_lookup_handler))
        .route("/store/orders/{id}", get(get_my_order_handler))
        .route("/store/orders/{id}/cod-swap", post(cod_swap_handler))
        .route("/store/orders/{id}/returns", post(request_return_handler))
}

fn require_cust(ctx: &RequestContext) -> Result<CustomerId, EngineError> {
    ctx.actor.customer_id().cloned().ok_or_else(|| {
        EngineError::Unauthorized("Authenticated customer token required".into())
    })
}

fn pii_keys() -> Result<CustomerPiiKeys, EngineError> {
    CustomerPiiKeys::try_new(
        SecretString::new("storeos_cust_seal_key_32bytes_min!"),
        SecretString::new("storeos_cust_hmac_key_32bytes_min!"),
    )
}

async fn patch_me_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Json(input): Json<UpdateSelfProfileInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let keys = pii_keys()?;
        let dto = CustomerService::update_self_profile(env.store(), &env.event_sink, &sf.ctx, &keys, &cid, input, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &dto, &[])
    })).await
}

async fn list_my_addresses_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let keys = pii_keys()?;
        let list = CustomerService::list_customer_addresses(env.store(), &sf.ctx, &keys, &cid).await?;
        to_filtered_api_value(&sf.ctx, &list, &[])
    })).await
}

async fn upsert_my_address_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Json(input): Json<UpsertAddressInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let keys = pii_keys()?;
        let dto = CustomerService::upsert_customer_address(env.store(), &env.event_sink, &sf.ctx, &keys, &cid, input, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct DeleteAddrQuery { pub expected_version: Option<i64> }

async fn delete_my_address_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(addr_id): Path<String>, Query(q): Query<DeleteAddrQuery>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let aid = CustomerAddressId::parse(&addr_id)?;
        CustomerService::delete_customer_address(env.store(), &env.event_sink, &sf.ctx, &cid, &aid, q.expected_version, sf.edge.now_ms).await?;
        Ok(json!({ "deleted": true, "id": aid }))
    })).await
}

async fn list_wishlist_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let items = CustomerService::list_wishlist(env.store(), &sf.ctx, &cid).await?;
        to_filtered_api_value(&sf.ctx, &items, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AddWishlistBody { pub product_id: String, pub variant_id: Option<String> }

async fn add_wishlist_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Json(body): Json<AddWishlistBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let pid = ProductId::parse(&body.product_id)?;
        let vid = body.variant_id.as_deref().map(VariantId::parse).transpose()?;
        CustomerService::add_wishlist_item(env.store(), &env.event_sink, &sf.ctx, WishlistItemInput { customer_id: cid, product_id: pid.clone(), variant_id: vid }, sf.edge.now_ms).await?;
        Ok(json!({ "added": true, "product_id": pid }))
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct StoreOrdersQuery { pub page: Option<u32>, pub page_size: Option<u32> }

async fn list_my_orders_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Query(q): Query<StoreOrdersQuery>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let filter = OrderListFilter { customer_id: Some(cid), page: q.page, page_size: q.page_size, ..Default::default() };
        let res = OrderModuleService::list_orders(env.store(), &sf.ctx, filter).await?;
        to_filtered_api_value(&sf.ctx, &res, &["internal_note", "cost_minor"])
    })).await
}

async fn get_my_order_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let oid = OrderId::parse(&id)?;
        let dto = OrderModuleService::get_order(env.store(), &sf.ctx, &oid)
            .await
            .map_err(|e| mask_cross_tenant_error(e, "order", &id))?;
        if dto.order.customer_id.as_ref() != Some(&cid) {
            return Err(EngineError::NotFound { entity: "order".into(), id });
        }
        to_filtered_api_value(&sf.ctx, &dto, &["internal_note", "cost_minor"])
    })).await
}

async fn guest_order_lookup_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Json(input): Json<GuestOrderLookupInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let dto = OrderModuleService::get_order_by_guest_token(env.store(), &sf.ctx, input, sf.edge.now_ms).await?;
        to_filtered_api_value(&sf.ctx, &dto, &["internal_note", "cost_minor"])
    })).await
}

#[derive(Debug, Deserialize)]
struct BuyerCodSwapBody { pub expected_version: i64, pub raw_swap_token: String, pub payment_reference: Option<String> }

async fn cod_swap_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>, Json(body): Json<BuyerCodSwapBody>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = require_cust(&sf.ctx)?;
        let oid = OrderId::parse(&id)?;
        let existing = OrderModuleService::get_order(env.store(), &sf.ctx, &oid)
            .await
            .map_err(|e| mask_cross_tenant_error(e, "order", &id))?;
        if existing.order.customer_id.as_ref() != Some(&cid) {
            return Err(EngineError::NotFound { entity: "order".into(), id });
        }
        let out = OrderModuleService::swap_cod_to_upi_occ(
            env.store(), &env.event_sink, &sf.ctx, &oid, body.expected_version, &body.raw_swap_token, body.payment_reference, sf.edge.now_ms,
        ).await?;
        to_filtered_api_value(&sf.ctx, &out, &["internal_note", "cost_minor"])
    })).await
}

async fn request_return_handler(
    State(state): State<AppState>, sf: StorefrontCtx, Path(id): Path<String>, Json(mut input): Json<RequestReturnInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let _ = require_cust(&sf.ctx)?;
        input.order_id = OrderId::parse(&id)?;
        let ret = OrderModuleService::request_return(env.store(), &env.event_sink, &sf.ctx, input, sf.edge.now_ms)
            .await
            .map_err(|e| mask_cross_tenant_error(e, "order", &id))?;
        to_filtered_api_value(&sf.ctx, &ret, &[])
    })).await
}
