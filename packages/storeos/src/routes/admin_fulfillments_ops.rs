//! Admin Fulfillments, Carriers, SLA/NDR/RVP & Fleet/Dispatch Ops Routes (`surface-commerce`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_fulfillment::models_inputs::{
    BookCarrierAwbInput, CreateFulfillmentSetInput, CreatePackageTypeInput,
    CreatePickupManifestInput, CreateServiceZoneInput, CreateShippingOptionInput,
    CreateShippingOptionTypeInput, CreateShippingProfileInput, ReconcileCodRemittanceInput,
    RecordPackingSlipInput, RegisterCarrierConfigInput, ResolveNdrBuyerInput,
};
use storeos_fulfillment::models_logistics::ShippingQuoteRequest;
use storeos_fulfillment::models_tracking_v2::{
    CarrierLaneSlaInput, RecordScanAnomalyInput, ResolveRvpDisputeInput, RvpDisputeInput,
};
use storeos_fulfillment::service_anomalies::FulfillmentAnomalyService;
use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
use storeos_fulfillment::service_india_ops::IndiaLogisticsOpsService;
use storeos_fulfillment::service_options::FulfillmentOptionService;
use storeos_fulfillment::service_quoting::FulfillmentQuotingService;
use storeos_fulfillment::service_warehouse_ops::WarehouseDispatchService;
use storeos_fulfillment::service_zones::FulfillmentZoneService;
use storeos_kernel::types::{
    DeliveryTaskId, EngineError, FulfillmentId, NdrEventId, Paise, RiderId, ShippingProfileId,
};
use storeos_stock_location::sla_calendar::WEEKLY_OFF_SUN;
use storeos_tracking::models_fleet::DeliveryTaskStatus;
use storeos_tracking::models_telemetry::{
    AssignTaskInput, CreateDeliveryTaskInput, CreateRiderInput, CreateVehicleInput,
};
use storeos_tracking::service_dispatch::DispatchService;
use storeos_tracking::service_fleet::FleetService;

const FUL_REDACT: &[&str] = &["sealed_credentials", "sealed_webhook_secret", "raw_credentials_json", "raw_webhook_secret"];

pub fn admin_fulfillments_ops_router() -> Router<AppState> {
    Router::new()
        .route("/admin/fulfillment-providers", put(reg_provider_h))
        .route("/admin/fulfillment-sets", post(create_fset_h))
        .route("/admin/service-zones", post(create_szone_h))
        .route("/admin/shipping-profiles", post(create_sprof_h))
        .route("/admin/shipping-profiles/{id}", delete(delete_sprof_h))
        .route("/admin/shipping-option-types", post(create_otype_h))
        .route("/admin/package-types", post(create_pkg_h))
        .route("/admin/shipping-options", post(create_sopt_h))
        .route("/admin/shipping-options/quote", post(quote_opts_h))
        .route("/admin/carrier-configs", put(reg_carrier_h))
        .route("/admin/fulfillments/{id}/cancel", post(cancel_ful_h))
        .route("/admin/fulfillments/{id}/awb", post(book_awb_h))
        .route("/admin/fulfillments/cod-remittance", post(cod_remit_h))
        .route("/admin/fulfillments/{id}/packing-slips", post(packing_slip_h))
        .route("/admin/pickup-manifests", post(pickup_manifest_h))
        .route("/admin/fulfillments/slas", post(upsert_sla_h))
        .route("/admin/fulfillments/{id}/edd", post(compute_edd_h))
        .route("/admin/fulfillments/{id}/sla-check", post(check_sla_h))
        .route("/admin/fulfillments/{id}/anomalies", post(scan_anomaly_h))
        .route("/admin/fulfillments/{id}/rvp-dispute", post(submit_rvp_h))
        .route("/admin/fulfillments/{id}/rvp-dispute/resolve", post(resolve_rvp_h))
        .route("/admin/ndr/{id}/resolve", post(resolve_ndr_h))
        .route("/admin/riders", post(create_rider_h))
        .route("/admin/riders/{id}", get(get_rider_h))
        .route("/admin/vehicles", post(create_vehicle_h))
        .route("/admin/vehicles/{id}/odometer", patch(update_odo_h))
        .route("/admin/delivery-tasks", post(create_task_h))
        .route("/admin/delivery-tasks/{id}", get(get_task_h))
        .route("/admin/delivery-tasks/{id}/assign", post(assign_task_h))
        .route("/admin/delivery-tasks/{id}/transition", post(transition_task_h))
}

fn de_ful<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, EngineError> {
    serde_json::from_value(v).map_err(|e| EngineError::Validation {
        code: "INVALID_FULFILLMENT_INPUT",
        message: format!("Invalid fulfillment/tracking payload: {e}"),
    })
}

fn inject_ful_id(mut v: Value, key: &str, id: &str) -> Result<Map<String, Value>, EngineError> {
    let obj = v.as_object_mut().ok_or(EngineError::Validation {
        code: "INVALID_FULFILLMENT_INPUT",
        message: "Expected JSON object body".to_string(),
    })?;
    obj.insert(key.to_string(), Value::String(id.to_string()));
    Ok(std::mem::take(obj))
}

#[derive(Debug, Deserialize)]
struct ProvBody { pub provider_id: String, pub is_enabled: Option<bool> }
async fn reg_provider_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<ProvBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pid = FulfillmentZoneService::register_provider(env.store(), &admin.ctx, &b.provider_id, b.is_enabled.unwrap_or(true), env.now_ms()).await?;
        Ok(json!({ "provider_id": pid, "is_enabled": b.is_enabled.unwrap_or(true) }))
    })).await
}

async fn create_fset_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(mut v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        if let Some(m) = v.as_object_mut() { m.entry("metadata").or_insert(json!({})); }
        let inp: CreateFulfillmentSetInput = de_ful(v)?;
        let fs = FulfillmentZoneService::create_fulfillment_set(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &fs, &[])
    })).await
}

async fn create_szone_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(mut v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        if let Some(arr) = v.get_mut("geo_zones").and_then(Value::as_array_mut) {
            for gz in arr { if let Some(m) = gz.as_object_mut() { m.entry("metadata").or_insert(json!({})); } }
        }
        let inp: CreateServiceZoneInput = de_ful(v)?;
        let sz = FulfillmentZoneService::create_service_zone(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &sz, &[])
    })).await
}

async fn create_sprof_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(mut v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        if let Some(m) = v.as_object_mut() { m.entry("metadata").or_insert(json!({})); }
        let inp: CreateShippingProfileInput = de_ful(v)?;
        let sp = FulfillmentZoneService::create_shipping_profile(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &sp, &[])
    })).await
}

async fn delete_sprof_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pid = ShippingProfileId::parse(&id)?;
        FulfillmentZoneService::delete_shipping_profile(env.store(), &admin.ctx, &pid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": pid }))
    })).await
}

async fn create_otype_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreateShippingOptionTypeInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let ot = FulfillmentZoneService::create_shipping_option_type(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ot, &[])
    })).await
}

async fn create_pkg_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreatePackageTypeInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let pt = FulfillmentOptionService::create_package_type(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &pt, &[])
    })).await
}

async fn create_sopt_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(mut v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        if let Some(m) = v.as_object_mut() {
            m.entry("rules").or_insert(json!([]));
            m.entry("slabs").or_insert(json!([]));
            m.entry("data").or_insert(json!({}));
            m.entry("metadata").or_insert(json!({}));
        }
        let inp: CreateShippingOptionInput = de_ful(v)?;
        let opt = FulfillmentOptionService::create_shipping_option(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &opt, &[])
    })).await
}

async fn quote_opts_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<ShippingQuoteRequest>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let q = FulfillmentQuotingService::quote_shipping_for_cart(env.store(), &admin.ctx, &req, None).await?;
        to_filtered_api_value(&admin.ctx, &q, &[])
    })).await
}

async fn reg_carrier_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<RegisterCarrierConfigInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cfg = IndiaLogisticsOpsService::register_carrier_config(
            env.store(), &admin.ctx, &env.jwt_secret, "default_shop_dek_v1", inp, env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &cfg, FUL_REDACT)
    })).await
}

async fn cancel_ful_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let fid = FulfillmentId::parse(&id)?;
        let f = FulfillmentLifecycleService::cancel_fulfillment(env.store(), &admin.ctx, &fid, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &f, FUL_REDACT)
    })).await
}

async fn book_awb_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_ful_id(v, "fulfillment_id", &id)?;
        let inp: BookCarrierAwbInput = de_ful(Value::Object(m))?;
        let f = IndiaLogisticsOpsService::book_carrier_awb(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &f, FUL_REDACT)
    })).await
}

async fn cod_remit_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<ReconcileCodRemittanceInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = IndiaLogisticsOpsService::reconcile_cod_remittance(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, FUL_REDACT)
    })).await
}

async fn packing_slip_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let m = inject_ful_id(v, "fulfillment_id", &id)?;
        let inp: RecordPackingSlipInput = de_ful(Value::Object(m))?;
        let ps = WarehouseDispatchService::record_packing_slip(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ps, FUL_REDACT)
    })).await
}

async fn pickup_manifest_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreatePickupManifestInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let man = WarehouseDispatchService::create_pickup_manifest(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &man, FUL_REDACT)
    })).await
}

async fn upsert_sla_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CarrierLaneSlaInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let sla = FulfillmentAnomalyService::upsert_carrier_lane_sla(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &sla, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct EddBody {
    pub origin_pincode: String,
    pub dest_pincode: String,
    pub provider_id: String,
    pub mode: String,
    pub placed_ms: Option<i64>,
    pub weekly_off_mask: Option<u8>,
}

async fn compute_edd_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<EddBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let fid = FulfillmentId::parse(&id)?;
        let edd = FulfillmentAnomalyService::compute_fulfillment_promised_edd(
            env.store(), &admin.ctx, &fid, &b.origin_pincode, &b.dest_pincode, &b.provider_id, &b.mode,
            b.placed_ms.unwrap_or_else(|| env.now_ms()), &[], b.weekly_off_mask.unwrap_or(WEEKLY_OFF_SUN), env.now_ms(),
        ).await?;
        Ok(json!({ "fulfillment_id": fid, "promised_edd_ms": edd }))
    })).await
}

async fn check_sla_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let fid = FulfillmentId::parse(&id)?;
        let breached = FulfillmentAnomalyService::check_sla_breach_and_stalled(env.store(), &env.event_sink, &admin.ctx, &fid, env.now_ms()).await?;
        Ok(json!({ "fulfillment_id": fid, "sla_breached": breached }))
    })).await
}

async fn scan_anomaly_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let mut m = inject_ful_id(v, "fulfillment_id", &id)?;
        m.entry("details_json").or_insert(json!("{}"));
        let inp: RecordScanAnomalyInput = de_ful(Value::Object(m))?;
        let anom = FulfillmentAnomalyService::record_scan_anomaly(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &anom, &[])
    })).await
}

async fn submit_rvp_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_ful_id(v, "fulfillment_id", &id)?;
        let inp: RvpDisputeInput = de_ful(Value::Object(m))?;
        let out = FulfillmentAnomalyService::submit_rvp_dispute(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn resolve_rvp_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let seller_payout = v.get("seller_payout_minor").and_then(Value::as_i64).map(Paise);
        let m = inject_ful_id(v, "fulfillment_id", &id)?;
        let inp: ResolveRvpDisputeInput = de_ful(Value::Object(m))?;
        let out = FulfillmentAnomalyService::resolve_rvp_dispute(env.store(), &env.event_sink, &admin.ctx, inp, seller_payout, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn resolve_ndr_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let _ = NdrEventId::parse(&id)?;
        let m = inject_ful_id(v, "ndr_id", &id)?;
        let inp: ResolveNdrBuyerInput = de_ful(Value::Object(m))?;
        let out = IndiaLogisticsOpsService::resolve_ndr_buyer_action(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &["phone_raw", "updated_phone"])
    })).await
}

async fn create_rider_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreateRiderInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let r = FleetService::create_rider(env.store(), &env.event_sink, &admin.ctx, Some(&env.jwt_secret), inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &r, &["phone_raw", "phone_sealed"])
    })).await
}

async fn get_rider_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = RiderId::parse(&id)?;
        let r = FleetService::get_rider(env.store(), &admin.ctx, &rid).await?
            .ok_or_else(|| EngineError::NotFound { entity: "rider".into(), id })?;
        to_filtered_api_value(&admin.ctx, &r, &["phone_raw", "phone_sealed"])
    })).await
}

async fn create_vehicle_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreateVehicleInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let vh = FleetService::create_vehicle(env.store(), &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &vh, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct OdoBody { pub new_odometer_meters: i64, pub expected_version: i64 }
async fn update_odo_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<OdoBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let vh = FleetService::update_odometer(env.store(), &admin.ctx, &id, b.new_odometer_meters, b.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &vh, &[])
    })).await
}

async fn create_task_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreateDeliveryTaskInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let t = DispatchService::create_delivery_task(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &t, &["otp_digest_hex"])
    })).await
}

async fn get_task_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let tid = DeliveryTaskId::parse(&id)?;
        let t = DispatchService::get_task(env.store(), &admin.ctx, &tid).await?
            .ok_or_else(|| EngineError::NotFound { entity: "delivery_task".into(), id })?;
        to_filtered_api_value(&admin.ctx, &t, &["otp_digest_hex"])
    })).await
}

async fn assign_task_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let m = inject_ful_id(v, "task_id", &id)?;
        let inp: AssignTaskInput = de_ful(Value::Object(m))?;
        let locks = env.locks();
        let t = DispatchService::assign_task(env.store(), &locks, &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &t, &["otp_digest_hex"])
    })).await
}

#[derive(Debug, Deserialize)]
struct TaskTransBody { pub to_status: DeliveryTaskStatus, pub reason: Option<String> }
async fn transition_task_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<TaskTransBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let tid = DeliveryTaskId::parse(&id)?;
        let t = DispatchService::transition_task_status(env.store(), &env.event_sink, &admin.ctx, &tid, b.to_status, b.reason.as_deref(), env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &t, &["otp_digest_hex"])
    })).await
}
