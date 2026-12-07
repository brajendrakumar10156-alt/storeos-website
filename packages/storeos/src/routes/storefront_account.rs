//! Storefront Customer/Account/Payload Routes (`/store/orders/:id/invoice-payload`,
//! `/store/files/presign`, `/store/customers/me`, `/store/loyalty/me`, `/store/tracking/:token`).

use crate::gateway::auth_extractors::StorefrontCtx;
use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_customer::{CustomerPiiKeys, CustomerService};
use storeos_file::{presign_validated_media_put, B2S3Config, FileAccess, FilePurpose};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{EngineError, OrderId, SecretString};
use storeos_loyalty::LoyaltyService;
use storeos_order::inputs::GuestOrderLookupInput;
use storeos_order::OrderModuleService;
use storeos_tax::GstRepository;

pub fn storefront_account_router() -> Router<AppState> {
    Router::new()
        .route(
            "/store/orders/{id}/invoice-payload",
            get(order_invoice_payload_handler),
        )
        .route("/store/files/presign", post(presign_store_file_handler))
        .route("/store/customers/me", get(customer_me_handler))
        .route("/store/loyalty/me", get(loyalty_me_handler))
        .route("/store/tracking/{token}", get(tracking_lookup_handler))
}

#[derive(Debug, Deserialize)]
struct InvoicePayloadQuery {
    pub guest_token: Option<String>,
}

async fn order_invoice_payload_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Path(id): Path<String>,
    Query(q): Query<InvoicePayloadQuery>,
) -> Response {
    let req_id = sf.edge.request_id.clone();
    let ctx = sf.ctx.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let ord_id = OrderId::parse(&id)?;
                let order = if let Some(tok) = q.guest_token {
                    OrderModuleService::get_order_by_guest_token(
                        env.store(),
                        &ctx,
                        GuestOrderLookupInput {
                            order_id: ord_id,
                            guest_token: tok,
                            email: None,
                            phone: None,
                        },
                        env.now_ms(),
                    )
                    .await?
                } else {
                    OrderModuleService::get_order(env.store(), &ctx, &ord_id).await?
                };
                let gst_inv = match order.order.invoice_id {
                    Some(ref inv_id) => {
                        GstRepository::find_invoice_by_id(env.store(), &ctx.shop_id, inv_id).await?
                    }
                    None => None,
                };
                let inv_no = gst_inv
                    .as_ref()
                    .map(|g| g.invoice_number.as_str())
                    .unwrap_or(order.order.display_id.as_str());
                let hmac_msg = format!(
                    "inv_qr:{}:{}:{}:{}",
                    ctx.shop_id, order.order.id, inv_no, order.summary.current_order_total_minor
                );
                let verification_hmac = compute_hmac_sha256_hex(
                    env.webhook_secret.expose_secret().as_bytes(),
                    hmac_msg.as_bytes(),
                )?;
                Ok::<Value, EngineError>(json!({
                    "order_id": order.order.id,
                    "display_id": order.order.display_id,
                    "invoice_number": inv_no,
                    "currency": order.order.currency_code,
                    "total_minor": order.summary.current_order_total_minor,
                    "tax_total_minor": order.summary.tax_total_minor,
                    "items_count": order.items.len(),
                    "gst_invoice": gst_inv,
                    "verification_hmac": verification_hmac,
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
struct PresignStoreFileInput {
    pub purpose: Option<String>,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

async fn presign_store_file_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Json(body): Json<PresignStoreFileInput>,
) -> Response {
    let req_id = sf.edge.request_id.clone();
    let shop_id = sf.ctx.shop_id.clone();
    let now_ms = sf.edge.now_ms;
    let res = state
        .try_run_local(move |_env| {
            Box::pin(async move {
                let purpose = match body
                    .purpose
                    .as_deref()
                    .unwrap_or("dispute_evidence")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "product_media" => FilePurpose::ProductMedia,
                    _ => FilePurpose::DisputeEvidence,
                };
                let b2_cfg = B2S3Config::new(
                    "STOREOS_B2_KEY_ID_01",
                    "storeos_b2_app_secret_key_0123456789",
                    "storeos-media",
                    "us-west-004",
                    "s3.us-west-004.backblazeb2.com",
                )?;
                let (upload_url, bucket, object_key, mime, expires_secs, public_url, seo_slug) =
                    presign_validated_media_put(
                        &b2_cfg,
                        &shop_id,
                        purpose,
                        FileAccess::Private,
                        &body.file_name,
                        &body.mime_type,
                        body.size_bytes,
                        None,
                        None,
                        Some(300),
                        None,
                        false,
                        now_ms,
                    )?;
                Ok::<Value, EngineError>(json!({
                    "upload_url": upload_url,
                    "bucket": bucket,
                    "object_key": object_key,
                    "mime_type": mime,
                    "expires_secs": expires_secs,
                    "cdn_url": public_url,
                    "seo_slug": seo_slug,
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

async fn customer_me_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    let req_id = sf.edge.request_id.clone();
    let ctx = sf.ctx.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let cid = ctx.actor.customer_id().cloned().ok_or_else(|| {
                    EngineError::Unauthorized("Authenticated customer token required".into())
                })?;
                let keys = CustomerPiiKeys::try_new(
                    SecretString::new("storeos_cust_seal_key_32bytes_min!"),
                    SecretString::new("storeos_cust_hmac_key_32bytes_min!"),
                )?;
                let dto = CustomerService::retrieve_customer(env.store(), &ctx, &keys, &cid).await?;
                to_filtered_api_value(&ctx, &dto, &[])
            })
        })
        .await
        .and_then(|r| r);
    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn loyalty_me_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    let req_id = sf.edge.request_id.clone();
    let ctx = sf.ctx.clone();
    let now_ms = sf.edge.now_ms;
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let cid = ctx.actor.customer_id().cloned().ok_or_else(|| {
                    EngineError::Unauthorized("Authenticated customer token required".into())
                })?;
                LoyaltyService::get_loyalty_summary(
                    env.store(),
                    &ctx,
                    None,
                    &cid,
                    ctx.default_currency,
                    now_ms,
                )
                .await
            })
        })
        .await
        .and_then(|r| r);
    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn tracking_lookup_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Path(token): Path<String>,
) -> Response {
    let req_id = sf.edge.request_id.clone();
    let shop_id = sf.ctx.shop_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let tok_sha = storeos_kernel::security::hmac::sha256_hex(token.trim().as_bytes());
                let row = env
                    .store()
                    .query_one_opt(
                        "SELECT id, fulfillment_id, task_status, eta_secs FROM delivery_tasks WHERE shop_id = ? AND tracking_token_sha256 = ? LIMIT 1",
                        vec![(&shop_id).into(), tok_sha.into()],
                    )
                    .await?
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "tracking".to_string(),
                        id: "token".to_string(),
                    })?;
                Ok::<Value, EngineError>(json!(Map::from_iter(row)))
            })
        })
        .await
        .and_then(|r| r);
    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
