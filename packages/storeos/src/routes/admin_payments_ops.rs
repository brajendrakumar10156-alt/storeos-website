//! Admin Payment Collections, Sessions, Authorize/Capture, Refunds & Gateways (`surface-commerce`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, EngineError, OrderId, Paise, PaymentCollectionId, PaymentId,
    PaymentSessionId, RegionId, RefundId, RefundReasonId, SecretString,
};
use storeos_payment::models::{
    AuthorizeSessionInput, CapturePaymentInput, CreatePaymentCollectionInput,
    CreatePaymentSessionInput, GatewayEnvironment, PaymentCollectionFilter, RefundMethod,
    RequestRefundInput, UniversalGatewayBlueprintDto, UpsertProviderConfigInput,
};
use storeos_payment::service::PaymentModuleService;

const PAY_REDACT: &[&str] = &[
    "api_secret", "secondary_secret", "webhook_secret", "sealed_credentials", "sealed_webhook_secret",
];

pub fn admin_payments_ops_router() -> Router<AppState> {
    Router::new()
        .route("/admin/payment-collections", get(list_cols_h).post(create_col_h))
        .route("/admin/payment-collections/{id}", get(get_col_h))
        .route("/admin/payment-collections/{id}/attach-order", post(attach_order_h))
        .route("/admin/payment-collections/{id}/sessions", post(create_sess_h))
        .route("/admin/payment-sessions/{id}/authorize", post(authorize_sess_h))
        .route("/admin/payments/{id}/capture", post(capture_pay_h))
        .route("/admin/refund-reasons", post(create_rr_h))
        .route("/admin/payments/{id}/refunds", post(request_refund_h))
        .route("/admin/refunds/{id}/approve", post(approve_refund_h))
        .route("/admin/payment-providers", put(upsert_provider_h))
        .route("/admin/payment-blueprints", put(upsert_blueprint_h))
        .route("/admin/payment-account-holders", post(upsert_holder_h))
}

#[derive(Debug, Default, Deserialize)]
struct ColListQ {
    pub order_id: Option<OrderId>,
    pub offset: Option<u64>,
    pub limit: Option<u32>,
}

async fn list_cols_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ColListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let f = PaymentCollectionFilter { order_id: q.order_id, take: q.limit, skip: q.offset.unwrap_or(0), ..Default::default() };
        let res = PaymentModuleService::list_payment_collections(env.store(), &admin.ctx, f).await?;
        to_filtered_api_value(&admin.ctx, &res, PAY_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateColBody {
    pub order_id: Option<OrderId>,
    pub region_id: Option<RegionId>,
    pub currency_code: Option<CurrencyCode>,
    pub amount_minor: Paise,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

async fn create_col_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<CreateColBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreatePaymentCollectionInput {
            order_id: b.order_id, region_id: b.region_id,
            currency_code: b.currency_code.unwrap_or(CurrencyCode::INR),
            amount_minor: b.amount_minor, metadata: b.metadata,
        };
        let col = PaymentModuleService::create_payment_collection(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &col, PAY_REDACT)
    })).await
}

async fn get_col_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = PaymentCollectionId::parse(&id)?;
        let col = PaymentModuleService::retrieve_payment_collection(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &col, PAY_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct AttachOrderBody { pub expected_version: i64, pub order_id: OrderId }
async fn attach_order_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<AttachOrderBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = PaymentCollectionId::parse(&id)?;
        let col = PaymentModuleService::attach_order_to_collection(env.store(), &env.event_sink, &admin.ctx, &cid, b.expected_version, &b.order_id, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &col, PAY_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateSessBody {
    pub provider_id: String,
    pub idempotency_key: String,
    #[serde(default)]
    pub pass_gateway_fee_to_buyer: bool,
    #[serde(default)]
    pub gateway_fee_bps: u32,
    pub provider_order_id: Option<String>,
    pub workflow_response_key: Option<String>,
    pub ttl_ms: Option<i64>,
    #[serde(default)]
    pub data: Map<String, Value>,
}

async fn create_sess_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<CreateSessBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let cid = PaymentCollectionId::parse(&id)?;
        let locks = env.locks();
        let inp = CreatePaymentSessionInput {
            payment_collection_id: cid, provider_id: b.provider_id, idempotency_key: b.idempotency_key,
            pass_gateway_fee_to_buyer: b.pass_gateway_fee_to_buyer, gateway_fee_bps: b.gateway_fee_bps,
            provider_order_id: b.provider_order_id, workflow_response_key: b.workflow_response_key,
            ttl_ms: b.ttl_ms, data: b.data,
        };
        let sess = PaymentModuleService::create_payment_session(env.store(), &locks, &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &sess, PAY_REDACT)
    })).await
}

async fn authorize_sess_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let _ = PaymentSessionId::parse(&id)?;
        if let Some(m) = v.as_object_mut() {
            m.insert("session_id".into(), Value::String(id));
            m.entry("connector_data").or_insert(json!({}));
        }
        let inp: AuthorizeSessionInput = serde_json::from_value(v).map_err(|e| EngineError::Validation {
            code: "INVALID_PAYMENT_AUTH", message: format!("Invalid authorize payload: {e}"),
        })?;
        let locks = env.locks();
        let pay = PaymentModuleService::authorize_payment_session(env.store(), &locks, &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &pay, PAY_REDACT)
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct CaptureBody {
    pub amount_minor: Option<Paise>,
    pub connector_capture_id: Option<String>,
    pub expected_collection_version: Option<i64>,
}

async fn capture_pay_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<CaptureBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pid = PaymentId::parse(&id)?;
        let inp = CapturePaymentInput {
            payment_id: pid, amount_minor: b.amount_minor, connector_capture_id: b.connector_capture_id,
            expected_collection_version: b.expected_collection_version,
        };
        let pay = PaymentModuleService::capture_payment(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &pay, PAY_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateRefundReasonBody { pub label: String, pub raw_code: Option<String>, pub description: Option<String> }
async fn create_rr_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<CreateRefundReasonBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let code = b.raw_code.unwrap_or_else(|| b.label.to_ascii_lowercase().replace(' ', "_"));
        let rr = PaymentModuleService::create_refund_reason(env.store(), &env.event_sink, &admin.ctx, &b.label, &code, b.description, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &rr, PAY_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct ReqRefundBody {
    pub amount_minor: Paise,
    pub method: Option<RefundMethod>,
    pub refund_reason_id: Option<RefundReasonId>,
    pub idempotency_key: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub require_owner_approval: bool,
}

async fn request_refund_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<ReqRefundBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let pid = PaymentId::parse(&id)?;
        let inp = RequestRefundInput {
            payment_id: pid, amount_minor: b.amount_minor, method: b.method.unwrap_or(RefundMethod::GatewayNormal),
            refund_reason_id: b.refund_reason_id, idempotency_key: b.idempotency_key, note: b.note,
            require_owner_approval: b.require_owner_approval,
        };
        let rf = PaymentModuleService::request_refund(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &rf, PAY_REDACT)
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct ApproveRefundBody { pub connector_refund_id: Option<String> }
async fn approve_refund_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<ApproveRefundBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = RefundId::parse(&id)?;
        let rf = PaymentModuleService::approve_refund(env.store(), &env.event_sink, &admin.ctx, &rid, b.connector_refund_id, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &rf, PAY_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct UpsertProviderBody {
    pub provider_id: String,
    pub display_name: String,
    pub environment: Option<GatewayEnvironment>,
    pub is_enabled: Option<bool>,
    pub fee_bps: Option<u32>,
    pub priority_rank: Option<i32>,
    pub public_key_id: Option<String>,
    pub api_secret: Option<String>,
    pub secondary_secret: Option<String>,
    pub webhook_secret: Option<String>,
    pub extra_config: Option<Map<String, Value>>,
}

async fn upsert_provider_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<UpsertProviderBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpsertProviderConfigInput {
            provider_id: b.provider_id, display_name: Some(b.display_name),
            environment: b.environment.unwrap_or(GatewayEnvironment::Sandbox),
            is_enabled: b.is_enabled.unwrap_or(true), fee_bps: b.fee_bps.unwrap_or(0),
            priority_rank: b.priority_rank.unwrap_or(1), public_key_id: b.public_key_id,
            api_secret: b.api_secret.map(SecretString::new),
            secondary_secret: b.secondary_secret.map(SecretString::new),
            webhook_secret: b.webhook_secret.map(SecretString::new),
            extra_config: b.extra_config.unwrap_or_default(),
        };
        let cfg = PaymentModuleService::upsert_provider_config(env.store(), &env.event_sink, &admin.ctx, &env.jwt_secret, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &cfg, PAY_REDACT)
    })).await
}

async fn upsert_blueprint_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(bp): Json<UniversalGatewayBlueprintDto>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = PaymentModuleService::upsert_universal_blueprint(env.store(), &env.event_sink, &admin.ctx, bp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, PAY_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct UpsertHolderBody { pub customer_id: CustomerId, pub provider_id: String, pub external_id: String, #[serde(default)] pub metadata: Map<String, Value> }
async fn upsert_holder_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<UpsertHolderBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let ah = PaymentModuleService::upsert_account_holder(env.store(), &env.event_sink, &admin.ctx, b.customer_id, &b.provider_id, &b.external_id, b.metadata, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ah, PAY_REDACT)
    })).await
}
