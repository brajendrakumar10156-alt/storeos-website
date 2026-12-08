//! Admin Orders Ops Routes: Drafts, Policy, Lifecycle & Edits/Changes (`surface-commerce`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, GstInvoiceId, OrderChangeId, OrderId};
use storeos_order::inputs::{
    AddOrderChangeActionInput, BeginOrderChangeInput, CancelOrderInput, CreateDraftOrderInput,
    DraftOrderAddressInput, DraftOrderLineInput, ScanToPackInput, SyncShipmentRtoInput,
    UpdateStoreOrderPolicyInput,
};
use storeos_order::models::{OrderOrigin, OrderPaymentMode, OrderTaxCategory};
use storeos_order::models_ops::OrderChangeStatus;
use storeos_order::service::OrderModuleService;

pub fn admin_orders_ops_router() -> Router<AppState> {
    Router::new()
        .route("/admin/orders/policy", get(get_policy_h).put(update_policy_h))
        .route("/admin/orders/drafts", post(create_draft_h))
        .route("/admin/orders/drafts/{id}/convert", post(convert_draft_h))
        .route("/admin/orders/expire-stale", post(expire_stale_h))
        .route("/admin/orders/{id}/approve-hold", post(approve_hold_h))
        .route("/admin/orders/{id}/lock", post(lock_order_h))
        .route("/admin/orders/{id}/close-invoicing", post(close_inv_h))
        .route("/admin/orders/{id}/scan-to-pack", post(scan_pack_h))
        .route("/admin/orders/{id}/complete", post(complete_h))
        .route("/admin/orders/{id}/cancel", post(cancel_h))
        .route("/admin/orders/{id}/rto-sync", post(rto_sync_h))
        .route("/admin/orders/{id}/revert", post(revert_h))
        .route("/admin/orders/{id}/changes", post(begin_change_h))
        .route("/admin/order-changes/{id}/actions", post(add_action_h))
        .route("/admin/order-changes/{id}/preview", get(preview_change_h))
        .route("/admin/order-changes/{id}/confirm", post(confirm_change_h))
        .route("/admin/order-changes/{id}/decline", post(decline_change_h))
}

pub(crate) fn de_val<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, EngineError> {
    serde_json::from_value(v).map_err(|e| EngineError::Validation {
        code: "INVALID_ORDER_INPUT",
        message: format!("Invalid order payload: {e}"),
    })
}

pub(crate) fn inject_id(mut v: Value, key: &str, id: &str) -> Result<Map<String, Value>, EngineError> {
    let obj = v.as_object_mut().ok_or(EngineError::Validation {
        code: "INVALID_ORDER_INPUT",
        message: "Expected JSON object body".to_string(),
    })?;
    obj.insert(key.to_string(), Value::String(id.to_string()));
    Ok(std::mem::take(obj))
}

#[derive(Debug, Default, Deserialize)]
struct DraftLineBody {
    pub title: String,
    pub sku: Option<String>,
    pub barcode: Option<String>,
    pub hsn_code: Option<String>,
    pub quantity: i64,
    pub unit_price_minor: i64,
    #[serde(default)]
    pub cost_minor: i64,
    #[serde(default)]
    pub discount_minor: i64,
}

#[derive(Debug, Deserialize)]
struct DraftBody {
    pub origin: Option<OrderOrigin>,
    pub currency_code: Option<CurrencyCode>,
    pub customer_id: Option<storeos_kernel::types::CustomerId>,
    pub company_id: Option<storeos_kernel::types::CompanyId>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub payment_mode: Option<OrderPaymentMode>,
    pub shipping_address: Option<DraftOrderAddressInput>,
    pub billing_address: Option<DraftOrderAddressInput>,
    pub items: Vec<DraftLineBody>,
    pub customer_notes: Option<String>,
    pub internal_note: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

async fn get_policy_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let p = OrderModuleService::get_store_policy(env.store(), &admin.ctx, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &p, &[])
    })).await
}

async fn update_policy_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(v): Json<UpdateStoreOrderPolicyInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let p = OrderModuleService::update_store_policy(env.store(), &env.event_sink, &admin.ctx, v, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &p, &[])
    })).await
}

async fn create_draft_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<DraftBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let items = b.items.into_iter().map(|i| DraftOrderLineInput {
            variant_id: None, product_id: None, seller_id: None, shipping_profile_id: None,
            line_kind: storeos_cart::models::CartLineKind::Product, title: i.title, sku: i.sku,
            barcode: i.barcode, hsn_code: i.hsn_code, tax_category: OrderTaxCategory::Taxable,
            quantity: i.quantity, unit_price_minor: i.unit_price_minor,
            compare_at_unit_price_minor: None, cost_minor: i.cost_minor, discount_minor: i.discount_minor,
            is_tax_inclusive: false, requires_shipping: true, tax_lines: vec![], metadata: Map::new(),
        }).collect();
        let inp = CreateDraftOrderInput {
            origin: b.origin.unwrap_or(OrderOrigin::Draft),
            currency_code: b.currency_code.unwrap_or(CurrencyCode::INR),
            region_id: None, sales_channel_id: None, seller_id: None,
            customer_id: b.customer_id, company_id: b.company_id, email: b.email, phone: b.phone,
            sequence_code: None, custom_display_id: None,
            payment_mode: b.payment_mode.unwrap_or(OrderPaymentMode::ContactSeller),
            pay_link_token: None, po_number: None, po_date_ms: None, ship_until_ms: None, expires_at_ms: None,
            shipping_address: b.shipping_address, billing_address: b.billing_address,
            items, shipping_methods: vec![], customer_notes: b.customer_notes, internal_note: b.internal_note,
            metadata: b.metadata,
        };
        let o = OrderModuleService::create_draft_order(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct VerBody { pub expected_version: i64 }

async fn convert_draft_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<VerBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let o = OrderModuleService::convert_draft_to_order(env.store(), &env.event_sink, &admin.ctx, &oid, b.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn expire_stale_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let ids = OrderModuleService::expire_stale_unconfirmed_orders(env.store(), &env.event_sink, &admin.ctx, env.now_ms()).await?;
        Ok(json!({ "expired_order_ids": ids }))
    })).await
}

#[derive(Debug, Deserialize)]
struct HoldBody { pub expected_version: i64, pub approve: bool, pub reason: Option<String> }
async fn approve_hold_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<HoldBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let o = OrderModuleService::approve_or_hold_b2b_order(env.store(), &env.event_sink, &admin.ctx, &oid, b.expected_version, b.approve, b.reason, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct LockBody { pub expected_version: i64, pub is_locked: bool }
async fn lock_order_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<LockBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let o = OrderModuleService::set_order_locked(env.store(), &env.event_sink, &admin.ctx, &oid, b.expected_version, b.is_locked, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CloseInvBody { pub expected_version: i64, pub invoice_id: Option<GstInvoiceId>, #[serde(default)] pub close_invoicing: bool }
async fn close_inv_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<CloseInvBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let o = OrderModuleService::close_invoicing_or_attach_invoice(env.store(), &env.event_sink, &admin.ctx, &oid, b.expected_version, b.invoice_id, b.close_invoicing, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn scan_pack_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "order_id", &id)?;
        let inp: ScanToPackInput = de_val(Value::Object(m))?;
        let o = OrderModuleService::scan_to_pack_verify_occ(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CompleteBody { pub expected_version: i64, pub archive_reason: Option<String> }
async fn complete_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<CompleteBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let o = OrderModuleService::complete_or_archive_order(env.store(), &env.event_sink, &admin.ctx, &oid, b.expected_version, b.archive_reason, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn cancel_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "order_id", &id)?;
        let inp: CancelOrderInput = de_val(Value::Object(m))?;
        let o = OrderModuleService::cancel_order(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn rto_sync_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_id(v, "order_id", &id)?;
        let inp: SyncShipmentRtoInput = de_val(Value::Object(m))?;
        let o = OrderModuleService::sync_shipment_or_rto_status(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn revert_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<VerBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let oid = OrderId::parse(&id)?;
        let o = OrderModuleService::revert_last_version(env.store(), &env.event_sink, &admin.ctx, &oid, b.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

async fn begin_change_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let mut m = inject_id(v, "order_id", &id)?;
        m.entry("carry_over_promotions").or_insert(json!(true));
        m.entry("no_notification").or_insert(json!(false));
        m.entry("metadata").or_insert(json!({}));
        let inp: BeginOrderChangeInput = de_val(Value::Object(m))?;
        let ch = OrderModuleService::begin_order_change(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ch, &[])
    })).await
}

async fn add_action_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mut m = inject_id(v, "order_change_id", &id)?;
        m.entry("details").or_insert(json!({}));
        let inp: AddOrderChangeActionInput = de_val(Value::Object(m))?;
        let ch = OrderModuleService::add_change_action(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ch, &[])
    })).await
}

async fn preview_change_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = OrderChangeId::parse(&id)?;
        let pv = OrderModuleService::preview_order_change(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &pv, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct ConfirmChBody { pub expected_order_version: i64 }
async fn confirm_change_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<ConfirmChBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = OrderChangeId::parse(&id)?;
        let o = OrderModuleService::confirm_order_change(env.store(), &env.event_sink, &admin.ctx, &cid, b.expected_order_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &o, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct DeclineChBody { pub target: OrderChangeStatus, pub reason: Option<String> }
async fn decline_change_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<DeclineChBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = OrderChangeId::parse(&id)?;
        let ch = OrderModuleService::decline_or_cancel_change(env.store(), &env.event_sink, &admin.ctx, &cid, b.target, b.reason, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ch, &[])
    })).await
}
