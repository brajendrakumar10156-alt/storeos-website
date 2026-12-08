//! Admin Customers, Customer Groups, B2B Companies, Credit Ledger, DPDP Consents & GDPR Routes (`surface-commerce`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_customer::{
    AddCompanyMemberInput, AddCustomerNoteInput, AdjustStoreCreditInput, AuthorizeB2bCreditInput,
    CompanyRole, ConsentPurpose, CreateCompanyInput, CreateCustomerGroupInput, CreateCustomerInput,
    CustomerFilter, CustomerPiiKeys, CustomerService, CustomerStatus, RecordConsentInput,
    RepayB2bCreditInput, StoreCreditTxKind, UpdateCompanyInput, UpdateCustomerGroupInput,
    UpdateCustomerInput,
};
use storeos_kernel::types::{
    CompanyId, CurrencyCode, CustomerGroupId, CustomerId, EngineError, SecretString, SellerId,
};

pub fn admin_customers_router() -> Router<AppState> {
    Router::new()
        .route("/admin/customers", get(list_customers_handler).post(create_customer_handler))
        .route(
            "/admin/customers/{id}",
            get(get_customer_handler).patch(update_customer_handler).delete(delete_customer_handler),
        )
        .route("/admin/customers/{id}/restore", post(restore_customer_handler))
        .route("/admin/customers/{id}/merge-guest", post(merge_guest_handler))
        .route("/admin/customers/{id}/consents", get(list_consents_handler).post(record_consent_handler))
        .route("/admin/customers/{id}/notes", get(list_notes_handler).post(add_note_handler))
        .route("/admin/customers/{id}/history", get(list_history_handler))
        .route("/admin/customers/{id}/store-credit", get(get_store_credit_handler).post(adjust_store_credit_handler))
        .route("/admin/customers/{id}/gdpr-export", get(gdpr_export_handler))
        .route("/admin/customers/{id}/erasure", post(gdpr_erasure_handler))
        .route("/admin/customer-groups", get(list_groups_handler).post(create_group_handler))
        .route("/admin/customer-groups/{id}", axum::routing::patch(update_group_handler).delete(delete_group_handler))
        .route("/admin/customer-groups/{id}/members", post(add_group_members_handler))
        .route("/admin/companies", post(create_company_handler))
        .route("/admin/companies/{id}", get(get_company_handler).patch(update_company_handler))
        .route("/admin/companies/{id}/members", post(add_company_member_handler))
        .route("/admin/companies/{id}/credit/authorize", post(auth_company_credit_handler))
        .route("/admin/companies/{id}/credit/repay", post(repay_company_credit_handler))
        .route("/admin/companies/{id}/credit/ledger", get(list_credit_ledger_handler))
}

fn pii_keys() -> Result<CustomerPiiKeys, EngineError> {
    CustomerPiiKeys::try_new(
        SecretString::new("storeos_cust_seal_key_32bytes_min!"),
        SecretString::new("storeos_cust_hmac_key_32bytes_min!"),
    )
}

#[derive(Debug, Default, Deserialize)]
struct CustomersListQuery {
    pub q: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub seller_id: Option<SellerId>,
    pub group_id: Option<CustomerGroupId>,
    pub company_id: Option<CompanyId>,
    pub status: Option<CustomerStatus>,
    pub with_deleted: Option<bool>,
    pub take: Option<u32>,
    pub skip: Option<u64>,
}

async fn list_customers_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<CustomersListQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let filter = CustomerFilter {
            ids: vec![], email_query: q.email, phone_query: q.phone, seller_id: q.seller_id,
            group_id: q.group_id, company_id: q.company_id, status: q.status, has_account: None,
            q: q.q, with_deleted: q.with_deleted.unwrap_or(false), take: q.take, skip: q.skip.unwrap_or(0),
        };
        let pg = CustomerService::list_customers(env.store(), &admin.ctx, &keys, &filter).await?;
        to_filtered_api_value(&admin.ctx, &pg, &[])
    })).await
}

async fn create_customer_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateCustomerInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let dto = CustomerService::create_customer(env.store(), &env.event_sink, &admin.ctx, &keys, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_customer_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let cid = CustomerId::parse(&id)?;
        let dto = CustomerService::retrieve_customer(env.store(), &admin.ctx, &keys, &cid).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_customer_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut v): Json<Map<String, Value>>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        v.insert("customer_id".into(), Value::String(id));
        let input: UpdateCustomerInput = serde_json::from_value(Value::Object(v))
            .map_err(|e| EngineError::Validation { code: "INVALID_CUSTOMER_UPDATE", message: e.to_string() })?;
        let keys = pii_keys()?;
        let dto = CustomerService::update_customer_occ(env.store(), &env.event_sink, &admin.ctx, &keys, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct VerQuery { pub expected_version: i64 }

async fn delete_customer_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<VerQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        CustomerService::soft_delete_customer_occ(env.store(), &env.event_sink, &admin.ctx, &cid, q.expected_version, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": cid }))
    })).await
}

async fn restore_customer_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let cid = CustomerId::parse(&id)?;
        let dto = CustomerService::restore_customer(env.store(), &env.event_sink, &admin.ctx, &keys, &cid, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct MergeGuestBody { pub guest_customer_id: String }

async fn merge_guest_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<MergeGuestBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let target = CustomerId::parse(&id)?;
        let guest = CustomerId::parse(&b.guest_customer_id)?;
        CustomerService::merge_guest_into_customer(env.store(), &env.event_sink, &admin.ctx, &keys, &guest, &target, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &(), &[])
    })).await
}

async fn list_consents_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let list = CustomerService::list_consents(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct ConsentBody {
    pub purpose: ConsentPurpose,
    pub granted: bool,
    pub policy_version: String,
    pub policy_snapshot_hash: String,
    pub raw_ip: Option<String>,
    pub user_agent_summary: Option<String>,
}

async fn record_consent_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<ConsentBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let cid = CustomerId::parse(&id)?;
        let input = RecordConsentInput {
            customer_id: cid, purpose: b.purpose, granted: b.granted, policy_version: b.policy_version,
            policy_snapshot_hash: b.policy_snapshot_hash, raw_ip: b.raw_ip, user_agent_summary: b.user_agent_summary,
        };
        let dto = CustomerService::record_dpdp_consent(env.store(), &env.event_sink, &admin.ctx, &keys, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_notes_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let list = CustomerService::list_customer_notes(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AddNoteBody { #[serde(default)] pub is_public: bool, pub content: String }

async fn add_note_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<AddNoteBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let dto = CustomerService::add_customer_note(env.store(), &env.event_sink, &admin.ctx, AddCustomerNoteInput {
            customer_id: cid, is_public: b.is_public, content: b.content,
        }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_history_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let list = CustomerService::list_customer_history(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct CurrencyQuery { pub currency_code: Option<CurrencyCode> }

async fn get_store_credit_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<CurrencyQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let acct = CustomerService::get_store_credit_account(env.store(), &admin.ctx, &cid, q.currency_code.unwrap_or(CurrencyCode::INR)).await?;
        let txs = match &acct {
            Some(a) => CustomerService::list_store_credit_transactions(env.store(), &admin.ctx, &a.id).await?,
            None => vec![],
        };
        to_filtered_api_value(&admin.ctx, &json!({ "account": acct, "transactions": txs }), &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct StoreCreditBody {
    pub currency_code: CurrencyCode,
    pub tx_kind: StoreCreditTxKind,
    pub amount_minor: i64,
    pub reference_id: Option<String>,
    pub reason: String,
    pub expires_at_ms: Option<i64>,
}

async fn adjust_store_credit_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<StoreCreditBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let acct = CustomerService::adjust_store_credit(env.store(), &env.event_sink, &admin.ctx, AdjustStoreCreditInput {
            customer_id: cid, currency_code: b.currency_code, tx_kind: b.tx_kind,
            amount_minor: b.amount_minor, reference_id: b.reference_id, reason: b.reason, expires_at_ms: b.expires_at_ms,
        }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &acct, &[])
    })).await
}

async fn gdpr_export_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let cid = CustomerId::parse(&id)?;
        let out = CustomerService::export_customer_gdpr_bundle(env.store(), &admin.ctx, &keys, &cid, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn gdpr_erasure_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        CustomerService::anonymize_customer_erasure(env.store(), &env.event_sink, &admin.ctx, &cid, env.now_ms()).await?;
        Ok(json!({ "erased": true, "id": cid }))
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct SellerQuery { pub seller_id: Option<SellerId> }

async fn list_groups_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<SellerQuery>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let list = CustomerService::list_customer_groups(env.store(), &admin.ctx, q.seller_id.as_ref()).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn create_group_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateCustomerGroupInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let dto = CustomerService::create_customer_group(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_group_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut v): Json<Map<String, Value>>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        v.insert("group_id".into(), Value::String(id));
        let input: UpdateCustomerGroupInput = serde_json::from_value(Value::Object(v))
            .map_err(|e| EngineError::Validation { code: "INVALID_GROUP_UPDATE", message: e.to_string() })?;
        let dto = CustomerService::update_customer_group_occ(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_group_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let gid = CustomerGroupId::parse(&id)?;
        CustomerService::soft_delete_customer_group(env.store(), &env.event_sink, &admin.ctx, &gid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": gid }))
    })).await
}

#[derive(Debug, Deserialize)]
struct GroupMembersBody { pub customer_ids: Vec<String>, pub seller_id: Option<SellerId> }

async fn add_group_members_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<GroupMembersBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let gid = CustomerGroupId::parse(&id)?;
        let cids: Vec<CustomerId> = b.customer_ids.iter().map(|s| CustomerId::parse(s)).collect::<Result<_, _>>()?;
        let added = CustomerService::add_customers_to_group(env.store(), &env.event_sink, &admin.ctx, &gid, cids, b.seller_id.as_ref(), env.now_ms()).await?;
        Ok(json!({ "added": added }))
    })).await
}

async fn create_company_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateCompanyInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let dto = CustomerService::create_company(env.store(), &env.event_sink, &admin.ctx, &keys, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_company_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let cid = CompanyId::parse(&id)?;
        let dto = CustomerService::retrieve_company(env.store(), &admin.ctx, &keys, &cid).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_company_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut v): Json<Map<String, Value>>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        v.insert("company_id".into(), Value::String(id));
        let input: UpdateCompanyInput = serde_json::from_value(Value::Object(v))
            .map_err(|e| EngineError::Validation { code: "INVALID_COMPANY_UPDATE", message: e.to_string() })?;
        let keys = pii_keys()?;
        let dto = CustomerService::update_company_occ(env.store(), &env.event_sink, &admin.ctx, &keys, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CompanyMemberBody { pub customer_id: String, #[serde(default)] pub role: CompanyRole, pub single_order_limit_minor: Option<i64>, #[serde(default = "def_true")] pub is_active: bool }
const fn def_true() -> bool { true }

async fn add_company_member_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<CompanyMemberBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let dto = CustomerService::add_company_member(env.store(), &env.event_sink, &admin.ctx, AddCompanyMemberInput {
            company_id: CompanyId::parse(&id)?, customer_id: CustomerId::parse(&b.customer_id)?,
            role: b.role, single_order_limit_minor: b.single_order_limit_minor, is_active: b.is_active,
        }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AuthCreditBody { pub customer_id: String, pub amount_minor: i64, pub reference_id: Option<String>, #[serde(default)] pub controller_override: bool }

async fn auth_company_credit_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<AuthCreditBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = CustomerService::authorize_b2b_order_credit(env.store(), &env.event_sink, &admin.ctx, AuthorizeB2bCreditInput {
            company_id: CompanyId::parse(&id)?, customer_id: CustomerId::parse(&b.customer_id)?,
            amount_minor: b.amount_minor, reference_id: b.reference_id, controller_override: b.controller_override,
        }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct RepayCreditBody { pub expected_version: i64, pub amount_minor: i64, pub reference_id: Option<String>, pub note: Option<String> }

async fn repay_company_credit_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<RepayCreditBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let keys = pii_keys()?;
        let out = CustomerService::repay_company_credit(env.store(), &env.event_sink, &admin.ctx, &keys, RepayB2bCreditInput {
            company_id: CompanyId::parse(&id)?, expected_version: b.expected_version,
            amount_minor: b.amount_minor, reference_id: b.reference_id, note: b.note,
        }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn list_credit_ledger_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CompanyId::parse(&id)?;
        let list = CustomerService::list_company_credit_ledger(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}
