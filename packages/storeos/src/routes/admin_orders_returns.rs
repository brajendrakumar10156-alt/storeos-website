//! Admin Orders Returns, Claims, Exchanges, Transfers, Ledger & RTO Analytics (`surface-commerce`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::admin_orders_ops::{de_val, inject_id};
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use storeos_kernel::types::{OrderClaimId, OrderId, OrderTransactionId, ReturnId};
use storeos_order::inputs::{
    AcceptOrderTransferInput, AddOrderCreditLineInput, CreateOrderClaimInput,
    CreateOrderExchangeInput, ProcessReturnRefundInput, ReceiveReturnQcInput,
    RecordOrderTransactionInput, RequestOrderTransferInput, RequestReturnInput,
    UpsertReturnReasonInput,
};
use storeos_order::service::OrderModuleService;

pub fn admin_orders_returns_router() -> Router<AppState> {
    Router::new()
        .route("/admin/return-reasons", get(list_rr_h).post(upsert_rr_h))
        .route("/admin/orders/{id}/returns", post(request_return_h))
        .route("/admin/returns/{id}/approve", post(approve_return_h))
        .route("/admin/returns/{id}/receive-qc", post(receive_qc_h))
        .route("/admin/returns/{id}/refund", post(refund_return_h))
        .route("/admin/orders/{id}/claims", post(create_claim_h))
        .route("/admin/claims/{id}/review", post(review_claim_h))
        .route("/admin/orders/{id}/exchanges", post(create_exchange_h))
        .route("/admin/orders/{id}/reorder-link", post(reorder_link_h))
        .route("/admin/orders/{id}/transactions", post(record_tx_h))
        .route("/admin/orders/{id}/disputes/{tx_id}/resolve", post(resolve_dispute_h))
        .route("/admin/orders/{id}/credit-lines", post(credit_line_h))
        .route("/admin/orders/{id}/transfers", post(req_transfer_h))
        .route("/admin/order-transfers/{id}/accept", post(accept_transfer_h))
        .route("/admin/analytics/rto-summary", get(rto_summary_h))
        .route("/admin/analytics/rto-hash", get(rto_hash_h))
}

#[derive(Debug, Deserialize)]
struct VerBody { pub expected_version: i64 }

async fn list_rr_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let list = OrderModuleService::list_return_reasons(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn upsert_rr_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(mut v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        if let Some(m) = v.as_object_mut() { m.entry("metadata").or_insert(json!({})); }
        let inp: UpsertReturnReasonInput = de_val(v)?;
        let rr = OrderModuleService::upsert_return_reason(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &rr, &[])
    })).await
}

async fn request_return_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let mut m = inject_id(v, "order_id", &id)?;
        m.entry("no_notification").or_insert(json!(false));
        m.entry("metadata").or_insert(json!({}));
        let inp: RequestReturnInput = de_val(Value::Object(m))?;
        let r = OrderModuleService::request_return(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &r, &[])
    })).await
}

async fn approve_return_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<VerBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = ReturnId::parse(&id)?;
        let r = OrderModuleService::approve_return(env.store(), &env.event_sink, &admin.ctx, &rid, b.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &r, &[])
    })).await
}

async fn receive_qc_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "return_id", &id)?;
        let inp: ReceiveReturnQcInput = de_val(Value::Object(m))?;
        let r = OrderModuleService::receive_return_with_qc(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &r, &[])
    })).await
}

async fn refund_return_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "return_id", &id)?;
        let inp: ProcessReturnRefundInput = de_val(Value::Object(m))?;
        let r = OrderModuleService::process_return_refund(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &r, &[])
    })).await
}

async fn create_claim_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let mut m = inject_id(v, "order_id", &id)?;
        m.entry("no_notification").or_insert(json!(false));
        m.entry("metadata").or_insert(json!({}));
        let inp: CreateOrderClaimInput = de_val(Value::Object(m))?;
        let c = OrderModuleService::create_claim(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &c, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct ReviewClaimBody { pub expected_version: i64, pub approve: bool, pub override_refund_minor: Option<i64> }
async fn review_claim_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<ReviewClaimBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = OrderClaimId::parse(&id)?;
        let c = OrderModuleService::review_claim_outcome(env.store(), &env.event_sink, &admin.ctx, &cid, b.expected_version, b.approve, b.override_refund_minor, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &c, &[])
    })).await
}

async fn create_exchange_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let mut m = inject_id(v, "order_id", &id)?;
        m.entry("allow_backorder").or_insert(json!(false));
        m.entry("no_notification").or_insert(json!(false));
        m.entry("metadata").or_insert(json!({}));
        let inp: CreateOrderExchangeInput = de_val(Value::Object(m))?;
        let ex = OrderModuleService::create_and_confirm_exchange(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ex, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct ReorderBody { pub plain_token: Option<String>, pub max_uses: Option<i64>, pub ttl_ms: Option<i64> }
async fn reorder_link_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<ReorderBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let tok = b.plain_token.unwrap_or_else(|| format!("ro_{}", storeos_kernel::types::UlidId::new()));
        let lnk = OrderModuleService::issue_reorder_link(env.store(), &env.event_sink, &admin.ctx, &oid, tok, b.max_uses.unwrap_or(5), b.ttl_ms.unwrap_or(86_400_000), env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &lnk, &[])
    })).await
}

async fn record_tx_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "order_id", &id)?;
        let inp: RecordOrderTransactionInput = de_val(Value::Object(m))?;
        let o = OrderModuleService::record_order_transaction(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct DisputeResBody { pub merchant_won: bool }
async fn resolve_dispute_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path((id, tx_id)): Path<(String, String)>, Json(b): Json<DisputeResBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let tid = OrderTransactionId::parse(&tx_id)?;
        let o = OrderModuleService::resolve_dispute_hold(env.store(), &env.event_sink, &admin.ctx, &oid, &tid, b.merchant_won, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn credit_line_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "order_id", &id)?;
        let inp: AddOrderCreditLineInput = de_val(Value::Object(m))?;
        let o = OrderModuleService::add_order_credit_line(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn req_transfer_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let m = inject_id(v, "order_id", &id)?;
        let inp: RequestOrderTransferInput = de_val(Value::Object(m))?;
        let tr = OrderModuleService::request_order_transfer(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &tr, &["transfer_token_hash"])
    })).await
}

async fn accept_transfer_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "transfer_id", &id)?;
        let inp: AcceptOrderTransferInput = de_val(Value::Object(m))?;
        let tr = OrderModuleService::accept_order_transfer(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &tr, &["transfer_token_hash"])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct RtoSumQ { pub from_ms: Option<i64>, pub to_ms: Option<i64> }
async fn rto_summary_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<RtoSumQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = OrderModuleService::analytics_rto_summary(env.store(), &admin.ctx, q.from_ms, q.to_ms, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct RtoHashQ { pub phone: String }
async fn rto_hash_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<RtoHashQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let count = OrderModuleService::lookup_rto_hash_count(env.store(), &admin.ctx, &q.phone).await?;
        Ok(json!({ "rto_count": count }))
    })).await
}
