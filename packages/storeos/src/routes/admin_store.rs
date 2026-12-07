//! Admin Store Management, Multi-Domain Routing, Legal Companies, Brand Profile, Policies, Redirects & Sequences.

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::{to_filtered_api_value, CursorPageParams};
use crate::routes::route_helpers::{clamp_page_size, exec_json, filtered_page_json};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_kernel::types::{
    StoreCompanyId, StoreDomainId, StoreRedirectId,
};
use storeos_store::{
    AddStoreDomainInput, CreateStoreCompanyInput, CreateStoreInput, CreateStoreRedirectInput,
    DomainVerificationStatus, ListStoresFilter, SequenceDocType, StoreBrandService,
    StoreCompanyService, StoreDomainService, StoreOnboardingService, StorePolicyService,
    StoreRedirectService, StoreSequenceService, StoreService, StoreVersionInput,
    UpdateStoreClosureInput, UpdateStoreCompanyInput, UpdateStoreDomainRoutingInput,
    UpdateStoreInput, UpdateStoreOperationalStatusInput, UpsertStoreBrandProfileInput,
    UpsertStorePolicyInput, UpsertStoreSequenceInput,
};

pub fn admin_store_router() -> Router<AppState> {
    Router::new()
        .route("/admin/stores", get(list_stores_handler).post(create_store_handler))
        .route("/admin/stores/slug-check", get(slug_check_handler))
        .route("/admin/stores/current", get(get_current_store_handler).patch(update_current_store_handler).delete(delete_current_store_handler))
        .route("/admin/stores/current/full", get(get_current_store_full_handler))
        .route("/admin/stores/current/restore", post(restore_current_store_handler))
        .route("/admin/stores/current/operational-status", post(operational_status_handler))
        .route("/admin/stores/current/closure", post(closure_handler))
        .route("/admin/stores/domains", get(list_domains_handler).post(add_domain_handler))
        .route("/admin/stores/domains/{id}/verify", post(verify_domain_handler))
        .route("/admin/stores/domains/{id}/set-primary", post(set_primary_domain_handler))
        .route("/admin/stores/domains/{id}/routing", patch(update_domain_routing_handler))
        .route("/admin/stores/domains/{id}", delete(delete_domain_handler))
        .route("/admin/stores/companies", get(list_companies_handler).post(create_company_handler))
        .route("/admin/stores/companies/{id}", get(get_company_handler).patch(update_company_handler).delete(delete_company_handler))
        .route("/admin/stores/brand", get(get_brand_handler).put(upsert_brand_handler))
        .route("/admin/stores/policies", get(get_policy_handler).put(upsert_policy_handler))
        .route("/admin/stores/redirects", get(list_redirects_handler).post(create_redirect_handler))
        .route("/admin/stores/redirects/{id}", delete(delete_redirect_handler))
        .route("/admin/stores/sequences", get(list_sequences_handler).post(upsert_sequence_handler))
        .route("/admin/stores/sequences/allocate", post(allocate_sequence_handler))
}

#[derive(Debug, Default, Deserialize)]
struct ListStoresQuery {
    pub take: Option<u32>,
    pub skip: Option<u64>,
    pub with_deleted: Option<bool>,
}

async fn list_stores_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ListStoresQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store", "read")?;
        let ps = clamp_page_size(q.take)?;
        let filter = ListStoresFilter {
            take: Some(u32::from(ps.get())),
            skip: q.skip.unwrap_or(0),
            with_deleted: q.with_deleted.unwrap_or(false),
        };
        let pg = StoreService::list_and_count_stores(env.store(), &admin.ctx, filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn create_store_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateStoreInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("store", "create")?;
        let dto = StoreService::create_store(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct SlugQuery { pub slug: String }

async fn slug_check_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<SlugQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store", "read")?;
        let dto = StoreService::check_slug_availability(env.store(), &q.slug).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_current_store_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store", "read")?;
        let dto = StoreService::retrieve_store(env.store(), &admin.ctx, &admin.ctx.shop_id).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_current_store_full_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store", "read")?;
        let dto = StoreDomainService::retrieve_store_full(env.store(), &admin.ctx, &admin.ctx.shop_id, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &["gate_password_hash", "gate_password_salt"])
    })).await
}

async fn update_current_store_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpdateStoreInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let dto = StoreService::update_store(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn operational_status_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpdateStoreOperationalStatusInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let dto = StoreService::update_operational_status(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn closure_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpdateStoreClosureInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let dto = StoreOnboardingService::update_store_closure(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_current_store_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<StoreVersionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "delete")?;
        StoreService::soft_delete_store(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

async fn restore_current_store_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<StoreVersionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let dto = StoreService::restore_store(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_domains_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store", "read")?;
        let list = StoreDomainService::list_store_domains(env.store(), &admin.ctx, &admin.ctx.shop_id).await?;
        serde_json::to_value(&list).map_err(|e| storeos_kernel::types::EngineError::Permanent(e.to_string()))
    })).await
}

async fn add_domain_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<AddStoreDomainInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let dto = StoreDomainService::add_store_domain(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        serde_json::to_value(&dto).map_err(|e| storeos_kernel::types::EngineError::Permanent(e.to_string()))
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct VerifyDomainBody {
    pub observed_txt_records: Vec<String>,
    pub observed_cname_targets: Option<Vec<String>>,
}

async fn verify_domain_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx,
    Path(id): Path<String>, Json(body): Json<VerifyDomainBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let did = StoreDomainId::parse(&id)?;
        let dto = StoreDomainService::verify_domain_dns_and_cname(
            env.store(), &env.event_sink, &admin.ctx, &did,
            &body.observed_txt_records, body.observed_cname_targets.as_deref(), env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn set_primary_domain_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx,
    Path(id): Path<String>, Json(body): Json<StoreVersionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let did = StoreDomainId::parse(&id)?;
        let dto = StoreDomainService::set_primary_store_domain(env.store(), &env.event_sink, &admin.ctx, &did, body.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_domain_routing_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx,
    Path(id): Path<String>, Json(input): Json<UpdateStoreDomainRoutingInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let did = StoreDomainId::parse(&id)?;
        let dto = StoreDomainService::update_store_domain_routing(env.store(), &env.event_sink, &admin.ctx, &did, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_domain_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx,
    Path(id): Path<String>, Query(q): Query<CursorPageParams>,
) -> Response {
    let expected_version = q.limit.unwrap_or(1) as i64;
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "delete")?;
        let did = StoreDomainId::parse(&id)?;
        StoreDomainService::soft_delete_store_domain(env.store(), &env.event_sink, &admin.ctx, &did, expected_version, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

async fn list_companies_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store_company", "read")?;
        let list = StoreCompanyService::list_companies(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn create_company_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateStoreCompanyInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("store_company", "create")?;
        let dto = StoreCompanyService::create_company(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_company_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store_company", "read")?;
        let cid = StoreCompanyId::parse(&id)?;
        let dto = StoreCompanyService::retrieve_company(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_company_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateStoreCompanyInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store_company", "update")?;
        let cid = StoreCompanyId::parse(&id)?;
        let dto = StoreCompanyService::update_company(env.store(), &env.event_sink, &admin.ctx, &cid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_company_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store_company", "delete")?;
        let cid = StoreCompanyId::parse(&id)?;
        StoreCompanyService::soft_delete_company(env.store(), &env.event_sink, &admin.ctx, &cid, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

async fn get_brand_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store", "read")?;
        let dto = StoreBrandService::get_brand_profile(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn upsert_brand_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertStoreBrandProfileInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let dto = StoreBrandService::upsert_brand_profile(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_policy_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store", "read")?;
        let dto = StorePolicyService::retrieve_store_policy(env.store(), &admin.ctx, &admin.ctx.shop_id, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &["gate_password_hash", "gate_password_salt"])
    })).await
}

async fn upsert_policy_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertStorePolicyInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store", "update")?;
        let dto = StorePolicyService::upsert_store_policy(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &["gate_password_hash", "gate_password_salt"])
    })).await
}

async fn list_redirects_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store_redirect", "read")?;
        let list = StoreRedirectService::list_redirects(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn create_redirect_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateStoreRedirectInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("store_redirect", "create")?;
        let domains = StoreDomainService::list_store_domains(env.store(), &admin.ctx, &admin.ctx.shop_id).await?;
        let verified_hosts: Vec<String> = domains
            .into_iter()
            .filter(|d| d.verification_status == DomainVerificationStatus::Verified)
            .map(|d| d.domain)
            .collect();
        let dto = StoreRedirectService::create_redirect(env.store(), &env.event_sink, &admin.ctx, input, &verified_hosts, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_redirect_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store_redirect", "delete")?;
        let rid = StoreRedirectId::parse(&id)?;
        StoreRedirectService::soft_delete_redirect(env.store(), &env.event_sink, &admin.ctx, &rid, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

async fn list_sequences_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("store_sequence", "read")?;
        let list = StoreSequenceService::list_sequences(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn upsert_sequence_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertStoreSequenceInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store_sequence", "update")?;
        let dto = StoreSequenceService::upsert_sequence(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AllocateSeqBody { pub doc_type: SequenceDocType, pub sequence_code: String }

async fn allocate_sequence_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<AllocateSeqBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("store_sequence", "update")?;
        let num = StoreSequenceService::allocate_next_number(env.store(), &admin.ctx, body.doc_type, &body.sequence_code, env.now_ms()).await?;
        Ok(json!({ "number": num }))
    })).await
}
