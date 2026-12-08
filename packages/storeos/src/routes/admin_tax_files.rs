//! Admin Tax Configuration, Regions/Rates, GST Compliance & Files Ops (UNGATED on both surfaces).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_file::models::{
    ConfirmUploadInput, DirectFileUploadInput, FileAccess, FileFilter, FilePurpose, FileStatus,
    FileStorageQuotaPolicy, UploadContentEncoding,
};
use storeos_file::provider::MemoryFileStorage;
use storeos_file::service::FileService;
use storeos_kernel::types::{
    CompanyId, CustomerGroupId, CustomerId, EngineError, FileId, GstInvoiceId, TaxExemptionCertId,
    TaxRateId, TaxRegionId,
};
use storeos_tax::models::{ReplacementPolicy, TaxScope};
use storeos_tax::models_gst::ExemptionStatus;
use storeos_tax::models_gst_inputs::{
    CreateEwayBillInput, CreateTaxExemptionCertInput, IssueCreditOrDebitNoteInput,
    ReviewTaxExemptionCertInput, UpsertTaxIdentifierInput, WithholdingRuleConfig,
};
use storeos_tax::models_inputs::{
    CreateTaxRateInput, CreateTaxRateRuleInput, CreateTaxRegionInput, ProviderConfigInput,
    ShippingTaxableInput, TaxCalculationContext, TaxableLineInput, UpdateTaxRateInput,
    UpdateTaxRegionInput,
};
use storeos_tax::service::TaxService;

const TAX_REDACT: &[&str] = &["raw_credentials_json", "sealed_credentials", "raw_value", "pan_raw"];

pub fn admin_tax_files_router() -> Router<AppState> {
    Router::new()
        .route("/admin/tax/providers", get(list_tprov_h).put(upsert_tprov_h))
        .route("/admin/tax/regions", get(list_treg_h).post(create_treg_h))
        .route("/admin/tax/regions/{id}", patch(update_treg_h).delete(delete_treg_h))
        .route("/admin/tax/rates", post(create_trate_h))
        .route("/admin/tax/rates/{id}", patch(update_trate_h).delete(delete_trate_h))
        .route("/admin/tax/rates/{id}/rules", put(set_trules_h))
        .route("/admin/tax/calculate", post(calc_tax_h))
        .route("/admin/tax/identifiers", post(upsert_tid_h))
        .route("/admin/tax/exemption-certs", post(create_cert_h))
        .route("/admin/tax/exemption-certs/{id}/review", post(review_cert_h))
        .route("/admin/tax/invoices/{id}/cancel", post(cancel_inv_h))
        .route("/admin/tax/credit-notes", post(credit_note_h))
        .route("/admin/tax/invoices/{id}/einvoice", post(einvoice_h))
        .route("/admin/tax/eway-bills", post(eway_h))
        .route("/admin/tax/ldc", post(ldc_h))
        .route("/admin/tax/withholding", post(withholding_h))
        .route("/admin/tax/ca-monthly-pack", post(ca_pack_h))
        .route("/admin/files/usage", get(file_usage_h))
        .route("/admin/files", get(list_files_h).post(upload_file_h))
        .route("/admin/files/{id}", get(get_file_h).delete(delete_file_h))
        .route("/admin/files/{id}/confirm", post(confirm_file_h))
        .route("/admin/files/{id}/presign-download", post(presign_dl_h))
}

async fn list_tprov_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = TaxService::list_tax_providers(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct TProvBody {
    pub provider_id: String,
    pub name: String,
    pub is_enabled: Option<bool>,
    pub raw_credentials_json: Option<String>,
    #[serde(default)]
    pub config_masked: Map<String, Value>,
}
async fn upsert_tprov_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<TProvBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = ProviderConfigInput {
            provider_id: b.provider_id, name: b.name, is_enabled: b.is_enabled.unwrap_or(true),
            capabilities: Default::default(), config_masked: b.config_masked,
            raw_credentials_json: b.raw_credentials_json,
        };
        let out = TaxService::upsert_tax_provider_config(env.store(), &env.event_sink, &admin.ctx, &env.jwt_secret, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct LimOffQ { pub limit: Option<u32>, pub offset: Option<u32> }
async fn list_treg_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<LimOffQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = TaxService::list_tax_regions(env.store(), &admin.ctx, q.limit, q.offset).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn create_treg_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreateTaxRegionInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let out = TaxService::create_tax_region(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn update_treg_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(inp): Json<UpdateTaxRegionInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = TaxRegionId::parse(&id)?;
        let out = TaxService::update_tax_region(env.store(), &env.event_sink, &admin.ctx, &rid, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn delete_treg_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = TaxRegionId::parse(&id)?;
        TaxService::delete_tax_region(env.store(), &env.event_sink, &admin.ctx, &rid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": rid }))
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateRateBody {
    pub tax_region_id: TaxRegionId,
    pub name: String,
    pub code: String,
    pub rate_ppm: i64,
    #[serde(default)]
    pub cess_ppm: i64,
    #[serde(default)]
    pub fixed_per_qty_minor: i64,
    pub tax_scope: Option<TaxScope>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_combinable: bool,
    #[serde(default)]
    pub is_compound: bool,
    pub price_include_override: Option<bool>,
    pub customer_group_id: Option<CustomerGroupId>,
    pub effective_from_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

async fn create_trate_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<CreateRateBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreateTaxRateInput {
            tax_region_id: b.tax_region_id, name: b.name, code: b.code, rate_ppm: b.rate_ppm,
            cess_ppm: b.cess_ppm, fixed_per_qty_minor: b.fixed_per_qty_minor,
            tax_scope: b.tax_scope.unwrap_or(TaxScope::All), is_default: b.is_default,
            is_combinable: b.is_combinable, is_compound: b.is_compound,
            price_include_override: b.price_include_override,
            customer_group_id: b.customer_group_id.map(|g| g.to_string()),
            effective_from_ms: b.effective_from_ms, expires_at_ms: b.expires_at_ms, metadata: b.metadata,
        };
        let out = TaxService::create_tax_rate(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn update_trate_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(inp): Json<UpdateTaxRateInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = TaxRateId::parse(&id)?;
        let out = TaxService::update_tax_rate(env.store(), &env.event_sink, &admin.ctx, &rid, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn delete_trate_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = TaxRateId::parse(&id)?;
        TaxService::delete_tax_rate(env.store(), &env.event_sink, &admin.ctx, &rid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": rid }))
    })).await
}

#[derive(Debug, Deserialize)]
struct SetRulesBody { pub rules: Vec<CreateTaxRateRuleInput> }
async fn set_trules_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<SetRulesBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = TaxRateId::parse(&id)?;
        let out = TaxService::set_tax_rate_rules(env.store(), &env.event_sink, &admin.ctx, &rid, b.rules, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CalcLineBody {
    pub line_id: String,
    pub product_id: Option<storeos_kernel::types::ProductId>,
    pub hsn_code: Option<String>,
    #[serde(default)]
    pub is_service: bool,
    pub quantity: i64,
    pub unit_price_minor: i64,
    #[serde(default)]
    pub line_discount_minor: i64,
}

#[derive(Debug, Deserialize)]
struct CalcTaxBody {
    pub order_or_cart_id: String,
    pub country_code: String,
    pub province_code: Option<String>,
    pub postal_code: Option<String>,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub items: Vec<CalcLineBody>,
    #[serde(default)]
    pub shipping: Vec<ShippingTaxableInput>,
    pub policy: Option<ReplacementPolicy>,
}

async fn calc_tax_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<CalcTaxBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let now = env.now_ms();
        let cctx = TaxCalculationContext {
            shop_id: admin.ctx.shop_id.clone(), order_or_cart_id: b.order_or_cart_id,
            country_code: b.country_code, province_code: b.province_code, postal_code: b.postal_code,
            customer_id: b.customer_id, company_id: b.company_id, customer_group_id: None,
            currency_decimal_digits: 2, automatic_taxes: true, force_tax_calculation: true,
            region_is_tax_inclusive: false, india_gst_mode: None, rounding_mode: Default::default(),
            cash_rounding_interval_minor: 0, shipping_strategy: Default::default(),
            order_discount_minor: 0, is_buyer_exempt: false, active_exemption_certs: vec![], tax_date_ms: now,
        };
        let items: Vec<TaxableLineInput> = b.items.into_iter().map(|i| TaxableLineInput {
            line_id: i.line_id, product_id: i.product_id.map(|p| p.to_string()), product_type_id: None,
            category_ids: vec![], collection_ids: vec![], tag_ids: vec![],
            hsn_code: i.hsn_code, is_service: i.is_service, is_giftcard: false, is_discountable: true,
            quantity: i.quantity, unit_price_minor: i.unit_price_minor,
            line_discount_minor: i.line_discount_minor, pref_is_tax_inclusive: None,
        }).collect();
        let out = TaxService::calculate_and_sync_tax_lines(
            env.store(), &env.event_sink, &admin.ctx, &cctx, &items, &b.shipping,
            b.policy.unwrap_or(ReplacementPolicy::Replace), now,
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn upsert_tid_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<UpsertTaxIdentifierInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = TaxService::upsert_tax_identifier(env.store(), &env.event_sink, &admin.ctx, &env.jwt_secret, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn create_cert_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreateTaxExemptionCertInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let out = TaxService::create_tax_exemption_cert(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct ReviewCertBody { pub expected_version: Option<i64>, pub status: ExemptionStatus }
async fn review_cert_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<ReviewCertBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = TaxExemptionCertId::parse(&id)?;
        let inp = ReviewTaxExemptionCertInput { cert_id: cid, expected_version: b.expected_version.unwrap_or(1), status: b.status };
        let out = TaxService::review_tax_exemption_cert(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CancelInvBody { pub reason: String }
async fn cancel_inv_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<CancelInvBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let iid = GstInvoiceId::parse(&id)?;
        let out = TaxService::cancel_gst_invoice(env.store(), &env.event_sink, &admin.ctx, &iid, &b.reason, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn credit_note_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<IssueCreditOrDebitNoteInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let out = TaxService::issue_credit_or_debit_note(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct EinvoiceBody {
    pub irn: Option<String>,
    pub ack_no: Option<String>,
    pub ack_dt: Option<String>,
    pub signed_qr_code: Option<String>,
    pub signed_invoice_jwt: Option<String>,
}
async fn einvoice_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<EinvoiceBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let iid = GstInvoiceId::parse(&id)?;
        let out = if let Some(ref irn) = b.irn {
            TaxService::record_irn_generated(
                env.store(), &env.event_sink, &admin.ctx, &iid, irn,
                b.ack_no.as_deref().unwrap_or("11202600001"), b.ack_dt.as_deref().unwrap_or("2026-12-07 10:00:00"),
                b.signed_qr_code.as_deref().unwrap_or("qr_placeholder"), b.signed_invoice_jwt.as_deref(), env.now_ms(),
            ).await?
        } else {
            TaxService::mark_irn_pending(env.store(), &env.event_sink, &admin.ctx, &iid, env.now_ms()).await?
        };
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn eway_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(inp): Json<CreateEwayBillInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let out = TaxService::create_eway_bill(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct LdcBody {
    pub pan_raw: String, pub section_code: String, pub certificate_no: String,
    pub reduced_rate_ppm: i64, pub limit_minor: i64, pub valid_from_ms: i64, pub valid_to_ms: i64,
}
async fn ldc_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<LdcBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let out = TaxService::upsert_lower_deduction_cert(
            env.store(), &env.event_sink, &admin.ctx, &env.jwt_secret, &b.pan_raw,
            &b.section_code, &b.certificate_no, b.reduced_rate_ppm, b.limit_minor, b.valid_from_ms, b.valid_to_ms, env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct WithholdBody { pub financial_year: String, pub invoice_id: GstInvoiceId, pub pan_raw: Option<String>, pub rule: WithholdingRuleConfig }
async fn withholding_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<WithholdBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let out = TaxService::evaluate_and_record_withholding(
            env.store(), &env.event_sink, &admin.ctx, &env.jwt_secret, &b.financial_year,
            &b.invoice_id, b.pan_raw.as_deref(), &b.rule, env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CaPackBody { pub period_yyyymm: String }
async fn ca_pack_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<CaPackBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let out = TaxService::build_and_persist_ca_monthly_pack(env.store(), &env.event_sink, &admin.ctx, &b.period_yyyymm, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, TAX_REDACT)
    })).await
}

async fn file_usage_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = FileService::get_storage_usage(env.store(), &admin.ctx, &FileStorageQuotaPolicy::default()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct FileListQ {
    purpose: Option<FilePurpose>,
    access: Option<FileAccess>,
    status: Option<FileStatus>,
    q: Option<String>,
    take: Option<u32>,
    skip: Option<u64>,
    with_deleted: Option<bool>,
}

async fn list_files_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<FileListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let f = FileFilter {
            ids: vec![], purpose: q.purpose, access: q.access, status: q.status,
            q: q.q, take: q.take, skip: q.skip.unwrap_or(0), with_deleted: q.with_deleted.unwrap_or(false),
        };
        let out = FileService::list_and_count_files(env.store(), &admin.ctx, f).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct UploadBody {
    pub file_name: String,
    pub declared_mime: Option<String>,
    pub purpose: FilePurpose,
    pub access: Option<FileAccess>,
    pub seo_title: Option<String>,
    pub encoding: Option<UploadContentEncoding>,
    pub bytes: Option<Vec<u8>>,
    pub utf8_text: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}
async fn upload_file_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<UploadBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let storage = MemoryFileStorage::new(None);
        let raw = b.bytes.unwrap_or_else(|| b.utf8_text.unwrap_or_default().into_bytes());
        let inp = DirectFileUploadInput {
            file_name: b.file_name, declared_mime: b.declared_mime, purpose: b.purpose,
            access: b.access, seo_title: b.seo_title,
            encoding: b.encoding.unwrap_or(UploadContentEncoding::Utf8Text),
            bytes: raw, convert_photo_preset: None, metadata: b.metadata,
        };
        let out = FileService::upload_file(env.store(), &env.event_sink, &storage, &admin.ctx, inp, &FileStorageQuotaPolicy::default(), env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn get_file_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = FileService::retrieve_file(env.store(), &admin.ctx, &id).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn confirm_file_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut v): Json<Value>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let _ = FileId::parse(&id)?;
        if let Some(m) = v.as_object_mut() { m.insert("file_id".into(), Value::String(id)); }
        let inp: ConfirmUploadInput = serde_json::from_value(v).map_err(|e| EngineError::Validation {
            code: "INVALID_FILE_CONFIRM", message: format!("Invalid confirm payload: {e}"),
        })?;
        let out = FileService::confirm_presigned_upload(env.store(), &env.event_sink, &admin.ctx, inp, &FileStorageQuotaPolicy::default(), env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct PresignDlBody { pub expires_secs: Option<u64> }
async fn presign_dl_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<PresignDlBody>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let fid = FileId::parse(&id)?;
        let storage = MemoryFileStorage::new(None);
        let url = FileService::presign_private_download(env.store(), &storage, &admin.ctx, &fid, b.expires_secs.unwrap_or(300), env.now_ms()).await?;
        Ok(json!({ "download_url": url }))
    })).await
}

async fn delete_file_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let fid = FileId::parse(&id)?;
        let storage = MemoryFileStorage::new(None);
        let deleted = FileService::delete_file(env.store(), &env.event_sink, &storage, &admin.ctx, fid, env.now_ms()).await?;
        Ok(json!({ "deleted_count": deleted }))
    })).await
}
