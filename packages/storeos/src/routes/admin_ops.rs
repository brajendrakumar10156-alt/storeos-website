//! Merchant Admin Tax/GST, WebGPU/WASM Render Payloads & Presigned B2 Uploads (`/admin/tax/*`, `/admin/files/presign`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse};
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use storeos_file::{presign_validated_media_put, B2S3Config, FileAccess, FilePurpose};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{EngineError, GstInvoiceId, OrderId, TaxGstinProfileId};
use storeos_tax::models::RoundingMode;
use storeos_tax::models_gst::{GstMode, GstTreatment, PartyAddressSnapshot};
use storeos_tax::models_gst_inputs::{
    GenerateGstInvoiceInput, GstInvoiceLineInput, SaveTaxConfigInput, UpsertGstinProfileInput,
};
use storeos_tax::{GstRepository, GstService};

pub fn admin_ops_router() -> Router<AppState> {
    let r = Router::new()
        .route("/admin/tax/config", post(save_tax_config_handler))
        .route("/admin/tax/profiles", post(upsert_gstin_profile_handler))
        .route("/admin/tax/invoices", post(generate_gst_invoice_handler))
        .route(
            "/admin/tax/invoices/{id}/render-payload",
            get(invoice_render_payload_handler),
        )
        .route("/admin/files/presign", post(admin_files_presign_handler));

    #[cfg(feature = "surface-commerce")]
    let r = r.route(
        "/admin/fulfillments/{id}/label-payload",
        get(fulfillment_label_payload_handler),
    );

    #[cfg(feature = "surface-billing-ops")]
    let r = r.merge(crate::routes::admin_billing::admin_billing_router());

    r
}

#[derive(Debug, Deserialize)]
struct SaveTaxCfgBody {
    pub seller_state_code: Option<String>,
    pub seller_upi_vpa: Option<String>,
}

async fn save_tax_config_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<SaveTaxCfgBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("tax_config", "update")?;
                let input = SaveTaxConfigInput {
                    gst_mode: GstMode::ExclusiveB2B,
                    composition_rate_ppm: 0,
                    default_gstin_profile_id: None,
                    seller_state_code: body.seller_state_code.or_else(|| Some("27".into())),
                    annual_turnover_minor: 0,
                    eway_threshold_minor: 5_000_000,
                    einvoice_turnover_threshold_minor: 5_000_000_000,
                    require_verified_gstin: false,
                    enable_tcs_tds: false,
                    b2cl_threshold_minor: 10_000_000,
                    rounding_mode: RoundingMode::default(),
                    cash_rounding_interval_minor: 0,
                    shipping_tax_strategy: Default::default(),
                    fixed_shipping_tax_bps: 0,
                    shipping_sac_code: "996812".to_string(),
                    seller_upi_vpa: body.seller_upi_vpa,
                };
                let cfg = GstService::save_tax_config(
                    env.store(), &env.event_sink, &admin.ctx, input, env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &cfg, &[])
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
struct UpsertProfileBody {
    pub legal_name: String,
    pub gstin: String,
    pub address_line_1: String,
    pub city: String,
    pub pincode: String,
    pub fiscal_year: Option<String>,
    pub invoice_prefix: Option<String>,
}

async fn upsert_gstin_profile_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<UpsertProfileBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("tax_config", "update")?;
                let input = UpsertGstinProfileInput {
                    seller_id: None,
                    location_id: None,
                    gstin: body.gstin,
                    legal_name: body.legal_name,
                    trade_name: None,
                    address_line_1: body.address_line_1,
                    address_line_2: None,
                    city: body.city,
                    pincode: body.pincode,
                    lut_number: None,
                    lut_valid_from_ms: None,
                    lut_valid_to_ms: None,
                    fiscal_year: body.fiscal_year.unwrap_or_else(|| "2026-27".to_string()),
                    invoice_prefix: body.invoice_prefix.unwrap_or_else(|| "INV".to_string()),
                    credit_note_prefix: "CN".to_string(),
                };
                let prof = GstService::upsert_gstin_profile(
                    env.store(), &env.event_sink, &admin.ctx, input, env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &prof, &[])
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
struct GenerateInvoiceBody {
    pub gstin_profile_id: String,
    pub order_id: String,
    pub buyer_name: String,
    pub buyer_state_code: String,
    pub buyer_pincode: String,
    pub sku: String,
    pub title: String,
    pub hsn_code: String,
    pub qty: i64,
    pub unit_price_minor: i64,
    pub gst_rate_ppm: i64,
}

async fn generate_gst_invoice_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<GenerateInvoiceBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("gst_invoice", "create")?;
                let input = GenerateGstInvoiceInput {
                    order_id: OrderId::parse(&body.order_id)?,
                    gstin_profile_id: TaxGstinProfileId::parse(&body.gstin_profile_id)?,
                    invoice_number_override: None,
                    place_of_supply_state_code: body.buyer_state_code.clone(),
                    buyer_gstin: None,
                    buyer_gst_category: GstTreatment::Consumer,
                    buyer_snapshot: PartyAddressSnapshot {
                        legal_name: body.buyer_name,
                        trade_name: None, gstin: None,
                        state_code: body.buyer_state_code,
                        address_line_1: "Delivery Address".to_string(),
                        address_line_2: None,
                        city: "Mumbai".to_string(),
                        pincode: body.buyer_pincode,
                        country_code: "IN".to_string(),
                    },
                    dispatch_snapshot: None, ship_snapshot: None,
                    is_reverse_charge: false, is_self_invoice: false, prefer_lut_wop: false,
                    lines: vec![GstInvoiceLineInput {
                        source_line_id: "ln_1".to_string(),
                        sku: body.sku, title: body.title, hsn_code: body.hsn_code,
                        uqc: "NOS".to_string(), qty: body.qty, unit_price_minor: body.unit_price_minor,
                        discount_minor: 0, gst_rate_ppm: body.gst_rate_ppm, cess_ppm: 0,
                        is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
                    }],
                    shipping_charge_minor: 0, is_paid: true,
                };
                let (invoice, lines) = GstService::generate_gst_invoice(
                    env.store(), &env.event_sink, &admin.ctx, input, env.now_ms(),
                )
                .await?;
                Ok::<Value, EngineError>(json!({ "invoice": invoice, "lines": lines }))
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn invoice_render_payload_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_read("gst_invoice", "read")?;
                let inv_id = GstInvoiceId::parse(&id)?;
                let inv = GstRepository::find_invoice_by_id(env.store(), &admin.ctx.shop_id, &inv_id)
                    .await?
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "gst_invoice".to_string(),
                        id: inv_id.to_string(),
                    })?;
                let lines =
                    GstRepository::list_invoice_lines(env.store(), &admin.ctx.shop_id, &inv.id).await?;
                let hmac_msg = format!(
                    "gst_qr:{}:{}:{}:{}",
                    admin.ctx.shop_id, inv.id, inv.invoice_number, inv.total_minor
                );
                let verification_hmac = compute_hmac_sha256_hex(
                    env.webhook_secret.expose_secret().as_bytes(),
                    hmac_msg.as_bytes(),
                )?;
                Ok::<Value, EngineError>(json!({
                    "render_engine": "shopkeeper_browser_wasm",
                    "invoice": inv,
                    "lines": lines,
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
struct AdminPresignBody {
    pub purpose: Option<String>,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

async fn admin_files_presign_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<AdminPresignBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("file", "create")?;
                let purpose = match body
                    .purpose
                    .as_deref()
                    .unwrap_or("product_media")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "dispute_evidence" => FilePurpose::DisputeEvidence,
                    "invoice_pdf" => FilePurpose::InvoiceDocument,
                    _ => FilePurpose::ProductMedia,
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
                        &b2_cfg, &admin.ctx.shop_id, purpose, FileAccess::Public,
                        &body.file_name, &body.mime_type, body.size_bytes,
                        None, None, Some(300), None, false, env.now_ms(),
                    )?;
                Ok::<Value, EngineError>(json!({
                    "upload_mode": "shopkeeper_webgpu_direct_put",
                    "upload_url": upload_url,
                    "bucket": bucket,
                    "object_key": object_key,
                    "mime_type": mime,
                    "expires_secs": expires_secs,
                    "public_url": public_url,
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

#[cfg(feature = "surface-commerce")]
async fn fulfillment_label_payload_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_read("fulfillment", "read")?;
                let fid = storeos_kernel::types::FulfillmentId::parse(&id)?;
                let ful =
                    storeos_fulfillment::repository_ops::FulfillmentOpsRepository::find_fulfillment(
                        env.store(),
                        &admin.ctx.shop_id,
                        &fid,
                    )
                    .await?
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "fulfillment".to_string(),
                        id: fid.to_string(),
                    })?;
                Ok::<Value, EngineError>(json!({
                    "render_engine": "shopkeeper_browser_wasm",
                    "fulfillment_id": ful.id,
                    "awb_number": ful.awb_number,
                    "provider_id": ful.provider_id,
                    "carrier_mode": ful.carrier_mode,
                    "destination_pincode": ful.destination_pincode,
                    "chargeable_grams": ful.chargeable_grams,
                    "collectable_cod_minor": ful.collectable_cod_minor,
                    "delivery_address": ful.delivery_address,
                    "items": ful.items,
                    "labels": ful.labels,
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
