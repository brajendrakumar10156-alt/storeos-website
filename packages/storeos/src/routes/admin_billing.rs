//! Self-Serve Merchant Billing Recovery Routes (`/admin/billing/*`, permitted even when `Halted`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse};
use crate::state::AppState;
use axum::extract::State;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};
use storeos_platform_billing::{PlatformBillingService, PlatformCryptoKeys, TopupUsageWalletInput};

pub fn admin_billing_router() -> Router<AppState> {
    Router::new()
        .route("/admin/billing/usage", get(billing_usage_handler))
        .route("/admin/billing/wallet/topup", post(billing_topup_handler))
        .route(
            "/admin/billing/confirm-checkout",
            post(billing_confirm_checkout_handler),
        )
}

async fn billing_usage_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_self_serve_billing("merchant_billing", "read")?;
                let summary = PlatformBillingService::get_usage_summary(
                    env.billing(),
                    &admin.ctx,
                    &admin.ctx.shop_id,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &summary, &[])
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
struct BillingTopupBody {
    pub amount_minor: i64,
    pub idempotency_key: String,
    pub payment_ref: Option<String>,
    pub note: Option<String>,
}

async fn billing_topup_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<BillingTopupBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_self_serve_billing("merchant_billing", "create")?;
                let (wallet, invoice) = PlatformBillingService::topup_usage_wallet(
                    env.billing(),
                    &env.event_sink,
                    &admin.ctx,
                    TopupUsageWalletInput {
                        shop_id: admin.ctx.shop_id.clone(),
                        amount_minor: Paise(body.amount_minor),
                        currency_code: CurrencyCode::INR,
                        tax_inclusive: None,
                        idempotency_key: body.idempotency_key,
                        payment_ref: body.payment_ref,
                        note: body.note,
                    },
                    env.now_ms(),
                )
                .await?;
                Ok::<Value, EngineError>(json!({ "wallet": wallet, "invoice": invoice }))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct ConfirmCheckoutBody {
    pub portal_client_secret: Option<String>,
    pub payment_ref: String,
}

async fn billing_confirm_checkout_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<ConfirmCheckoutBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_self_serve_billing("merchant_billing", "update")?;
                let keys = PlatformCryptoKeys {
                    master_seal_key: env.webhook_secret.clone(),
                    hmac_index_key: env.jwt_secret.clone(),
                };
                let sub = PlatformBillingService::confirm_initial_checkout(
                    env.billing(),
                    Some(env.store()),
                    &env.event_sink,
                    &admin.ctx,
                    &keys,
                    &admin.ctx.shop_id,
                    body.portal_client_secret.as_deref(),
                    &body.payment_ref,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &sub, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
