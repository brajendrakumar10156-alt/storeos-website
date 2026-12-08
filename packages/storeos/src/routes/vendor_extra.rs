//! Seller-scoped Vendor Product & Fulfillment Ops (`surface-commerce`) with strict 404 IDOR masking.

use crate::gateway::auth_extractors_ops::VendorCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Map, Value};
use storeos_fulfillment::models::{FulfillmentAddressDto, NdrBuyerAction};
use storeos_fulfillment::models_inputs::{
    BookCarrierAwbInput, RecordPackingSlipInput, ResolveNdrBuyerInput,
};
use storeos_fulfillment::models_logistics::PackingSlipLine;
use storeos_fulfillment::models_tracking_v2::{
    RecordScanAnomalyInput, RvpDisputeInput, ScanAnomalyKind, ScanAnomalySeverity,
};
use storeos_fulfillment::service_anomalies::FulfillmentAnomalyService;
use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
use storeos_fulfillment::service_india_ops::IndiaLogisticsOpsService;
use storeos_fulfillment::service_warehouse_ops::WarehouseDispatchService;
use storeos_kernel::types::{
    EngineError, FulfillmentId, NdrEventId, Paise, ProductId, SellerId,
};
use storeos_product::{ProductService, UpdateProductInput};

pub fn vendor_extra_router() -> Router<AppState> {
    Router::new()
        .route("/vendor/products/{id}", get(get_vendor_product_h).patch(update_vendor_product_h))
        .route("/vendor/fulfillments/{id}/awb", post(vendor_book_awb_h))
        .route("/vendor/fulfillments/{id}/packing-slips", post(vendor_packing_slip_h))
        .route("/vendor/fulfillments/{id}/cancel", post(vendor_cancel_fulfillment_h))
        .route("/vendor/fulfillments/{id}/edd", post(vendor_edd_h))
        .route("/vendor/fulfillments/{id}/anomalies", post(vendor_anomaly_h))
        .route("/vendor/fulfillments/{id}/rvp-dispute", post(vendor_rvp_dispute_h))
        .route("/vendor/ndr/{id}/resolve", post(vendor_resolve_ndr_h))
}

#[derive(Debug, Deserialize)]
struct VendorAwbReq {
    #[serde(default)] awb_number: Option<String>,
    #[serde(default)] tracking_url: Option<String>,
    #[serde(default)] label_url: Option<String>,
    #[serde(default)] carrier_name: Option<String>,
    freight_cost_minor: Paise,
    #[serde(default)] platform_fee_minor: Paise,
    #[serde(default)] ewb_number: Option<String>,
    #[serde(default)] eway_status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct VendorPackingSlipReq {
    slip_number: String, from_case_no: u32, to_case_no: u32,
    #[serde(default)] gross_weight_grams: Option<i64>, items: Vec<PackingSlipLine>,
}

#[derive(Debug, Deserialize)]
struct VendorEddReq {
    origin_pincode: String, dest_pincode: String, provider_id: String, mode: String,
    #[serde(default)] placed_ms: Option<i64>, #[serde(default)] weekly_off_mask: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct VendorAnomalyReq {
    #[serde(default)] tracking_event_id: Option<String>, anomaly_kind: ScanAnomalyKind,
    #[serde(default)] severity: ScanAnomalySeverity,
    #[serde(default = "def_obj")] details_json: String,
    #[serde(default)] billed_weight_grams: Option<i64>, #[serde(default)] chargeable_grams: Option<i64>,
}
fn def_obj() -> String { "{}".to_string() }

#[derive(Debug, Deserialize)]
struct VendorRvpDisputeReq { reason: String, #[serde(default)] evidence_url: Option<String> }

#[derive(Debug, Deserialize)]
struct VendorResolveNdrReq {
    action: NdrBuyerAction, #[serde(default)] updated_phone: Option<String>,
    #[serde(default)] updated_address: Option<FulfillmentAddressDto>,
    #[serde(default)] reschedule_date: Option<String>,
}

async fn get_vendor_product_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let pid = ProductId::parse(&id)?;
        let prod = ProductService::retrieve_product(env.store(), &vendor.ctx, &pid, env.now_ms())
            .await
            .map_err(|e| vendor.mask_idor(e, "product", pid.as_str()))?;
        if prod.seller_id.as_ref() != Some(&seller_id) {
            return Err(EngineError::NotFound { entity: "product".into(), id: pid.to_string() });
        }
        to_filtered_api_value(&vendor.ctx, &prod, &[])
    })).await
}

async fn update_vendor_product_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, Json(mut req): Json<UpdateProductInput>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let pid = ProductId::parse(&id)?;
        let prod = ProductService::retrieve_product(env.store(), &vendor.ctx, &pid, env.now_ms())
            .await
            .map_err(|e| vendor.mask_idor(e, "product", pid.as_str()))?;
        if prod.seller_id.as_ref() != Some(&seller_id) {
            return Err(EngineError::NotFound { entity: "product".into(), id: pid.to_string() });
        }
        if req.expected_version.is_none() {
            req.expected_version = Some(prod.version);
        }
        let upd = ProductService::update_product(env.store(), &env.event_sink, &vendor.ctx, &pid, req, env.now_ms())
            .await
            .map_err(|e| vendor.mask_idor(e, "product", pid.as_str()))?;
        to_filtered_api_value(&vendor.ctx, &upd, &[])
    })).await
}

async fn vendor_book_awb_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, Json(req): Json<VendorAwbReq>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let fulfillment_id = FulfillmentId::parse(&id)?;
        let inp = BookCarrierAwbInput {
            fulfillment_id, awb_number: req.awb_number, tracking_url: req.tracking_url, label_url: req.label_url,
            carrier_name: req.carrier_name, freight_cost_minor: req.freight_cost_minor, platform_fee_minor: req.platform_fee_minor,
            ewb_number: req.ewb_number, eway_status: req.eway_status,
        };
        let out = IndiaLogisticsOpsService::book_carrier_awb_for_seller(env.store(), &vendor.ctx, Some(&seller_id), inp, env.now_ms())
            .await.map_err(|e| vendor.mask_idor(e, "fulfillment", &id))?;
        to_filtered_api_value(&vendor.ctx, &out, &[])
    })).await
}

async fn vendor_packing_slip_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, Json(req): Json<VendorPackingSlipReq>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let fulfillment_id = FulfillmentId::parse(&id)?;
        let inp = RecordPackingSlipInput { fulfillment_id, slip_number: req.slip_number, from_case_no: req.from_case_no, to_case_no: req.to_case_no, gross_weight_grams: req.gross_weight_grams, items: req.items };
        let out = WarehouseDispatchService::record_packing_slip_for_seller(env.store(), &env.event_sink, &vendor.ctx, Some(&seller_id), inp, env.now_ms())
            .await.map_err(|e| vendor.mask_idor(e, "fulfillment", &id))?;
        to_filtered_api_value(&vendor.ctx, &out, &[])
    })).await
}

async fn vendor_cancel_fulfillment_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, _body: Option<Json<Map<String, Value>>>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let fulfillment_id = FulfillmentId::parse(&id)?;
        let out = FulfillmentLifecycleService::cancel_fulfillment_for_seller(env.store(), &vendor.ctx, Some(&seller_id), &fulfillment_id, env.now_ms())
            .await.map_err(|e| vendor.mask_idor(e, "fulfillment", &id))?;
        to_filtered_api_value(&vendor.ctx, &out, &[])
    })).await
}

async fn vendor_edd_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, Json(req): Json<VendorEddReq>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let fulfillment_id = FulfillmentId::parse(&id)?;
        let now = env.now_ms();
        let edd_ms = FulfillmentAnomalyService::compute_fulfillment_promised_edd_for_seller(
            env.store(), &vendor.ctx, Some(&seller_id), &fulfillment_id, &req.origin_pincode, &req.dest_pincode,
            &req.provider_id, &req.mode, req.placed_ms.unwrap_or(now), &[], req.weekly_off_mask.unwrap_or(1), now,
        ).await.map_err(|e| vendor.mask_idor(e, "fulfillment", &id))?;
        Ok(serde_json::json!({ "fulfillment_id": fulfillment_id, "promised_edd_ms": edd_ms }))
    })).await
}

async fn vendor_anomaly_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, Json(req): Json<VendorAnomalyReq>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let fulfillment_id = FulfillmentId::parse(&id)?;
        let inp = RecordScanAnomalyInput {
            fulfillment_id, caller_seller_id: Some(seller_id), tracking_event_id: req.tracking_event_id,
            anomaly_kind: req.anomaly_kind, severity: req.severity, details_json: req.details_json,
            billed_weight_grams: req.billed_weight_grams, chargeable_grams: req.chargeable_grams,
        };
        let out = FulfillmentAnomalyService::record_scan_anomaly(env.store(), &env.event_sink, &vendor.ctx, inp, env.now_ms())
            .await.map_err(|e| vendor.mask_idor(e, "fulfillment", &id))?;
        to_filtered_api_value(&vendor.ctx, &out, &[])
    })).await
}

async fn vendor_rvp_dispute_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, Json(req): Json<VendorRvpDisputeReq>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let fulfillment_id = FulfillmentId::parse(&id)?;
        let inp = RvpDisputeInput { fulfillment_id, caller_seller_id: Some(seller_id), reason: req.reason, evidence_url: req.evidence_url };
        let out = FulfillmentAnomalyService::submit_rvp_dispute(env.store(), &env.event_sink, &vendor.ctx, inp, env.now_ms())
            .await.map_err(|e| vendor.mask_idor(e, "fulfillment", &id))?;
        to_filtered_api_value(&vendor.ctx, &out, &[])
    })).await
}

async fn vendor_resolve_ndr_h(State(s): State<AppState>, vendor: VendorCtx, Path(id): Path<String>, Json(req): Json<VendorResolveNdrReq>) -> Response {
    exec_json(&s, vendor.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        let seller_id = SellerId::parse(&vendor.vendor_id)?;
        let ndr_id = NdrEventId::parse(&id)?;
        let inp = ResolveNdrBuyerInput { ndr_id, action: req.action, updated_phone: req.updated_phone, updated_address: req.updated_address, reschedule_date: req.reschedule_date };
        let out = IndiaLogisticsOpsService::resolve_ndr_buyer_action_for_caller(env.store(), &vendor.ctx, Some(&seller_id), None, inp, env.now_ms())
            .await.map_err(|e| vendor.mask_idor(e, "ndr_event", &id))?;
        to_filtered_api_value(&vendor.ctx, &out, &[])
    })).await
}
