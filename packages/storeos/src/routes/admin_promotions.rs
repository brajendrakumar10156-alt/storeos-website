//! Admin Promotions & Campaigns Routes (`surface-commerce`).
//! Never exposes raw bulk unsealed voucher codes or code HMACs via standard CRUD endpoints.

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
use storeos_kernel::types::{CampaignId, EngineError, PromotionId, PromotionRuleId};
use storeos_promotion::crud_campaigns::UpdateCampaignInput;
use storeos_promotion::crud_management_ops::UpdatePromotionRuleInput;
use storeos_promotion::crud_promotions::UpdatePromotionInput;
use storeos_promotion::crud_queries::{ListCampaignsFilter, ListPromotionsFilter};
use storeos_promotion::models::{PromoStatus, PromoType, PromotionLane, RuleScope};
use storeos_promotion::models_requests::{
    CreateCampaignRequest, CreateCodeBatchRequest, CreatePaymentOfferQuoteRequest,
    CreatePromotionFullRequest, CreateRuleInput, ReverseRedemptionRequest, UpsertBudgetRequest,
    UpsertStrategyRuleRequest,
};
use storeos_promotion::service::PromotionService;

const PROMO_REDACT: &[&str] = &["code_hmac", "code_hash", "sealed_secret", "hmac_pepper"];

pub fn admin_promotions_router() -> Router<AppState> {
    Router::new()
        .route("/admin/campaigns", get(list_campaigns_handler).post(create_campaign_handler))
        .route(
            "/admin/campaigns/{id}",
            get(get_campaign_handler).patch(update_campaign_handler).delete(delete_campaign_handler),
        )
        .route("/admin/campaigns/{id}/budget", axum::routing::put(upsert_budget_handler))
        .route(
            "/admin/campaigns/{id}/promotions",
            post(add_campaign_promos_handler).delete(remove_campaign_promos_handler),
        )
        .route("/admin/promotions", get(list_promotions_handler).post(create_promotion_handler))
        .route(
            "/admin/promotions/{id}",
            get(get_promotion_handler).patch(update_promotion_handler).delete(delete_promotion_handler),
        )
        .route(
            "/admin/promotions/{id}/rules",
            get(list_promo_rules_handler)
                .post(add_promo_rules_handler)
                .patch(update_promo_rules_handler)
                .delete(remove_promo_rules_handler),
        )
        .route("/admin/promotions/{id}/code-batches", post(generate_code_batch_handler))
        .route("/admin/strategy-rules", post(upsert_strategy_rule_handler))
        .route("/admin/promotions/payment-offer-quotes", post(create_payment_quote_handler))
        .route("/admin/promotions/redemptions/reverse", post(reverse_redemption_handler))
}

#[derive(Debug, Default, Deserialize)]
struct CampaignsQuery { pub q: Option<String>, pub seller_id: Option<String>, pub limit: Option<i64>, pub offset: Option<i64> }

async fn list_campaigns_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<CampaignsQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("campaign", "read")?;
        let filter = ListCampaignsFilter {
            q: q.q, seller_id: q.seller_id, limit: q.limit.unwrap_or(50).clamp(1, 200), offset: q.offset.unwrap_or(0).max(0),
        };
        let (rows, total) = PromotionService::list_and_count_campaigns(env.store(), &admin.ctx, filter).await?;
        let items: Vec<Value> = rows.into_iter().map(|(c, b)| json!({ "campaign": c, "budget": b })).collect();
        to_filtered_api_value(&admin.ctx, &json!({ "items": items, "total": total }), PROMO_REDACT)
    })).await
}

async fn create_campaign_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreateCampaignRequest>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("campaign", "create")?;
        let (campaign, budget) = PromotionService::create_campaign(env.store(), &env.event_sink, &admin.ctx, req, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &json!({ "campaign": campaign, "budget": budget }), PROMO_REDACT)
    })).await
}

async fn get_campaign_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("campaign", "read")?;
        let cid = CampaignId::parse(&id)?;
        let (campaign, budget) = PromotionService::retrieve_campaign(env.store(), &admin.ctx, &cid).await?
            .ok_or_else(|| EngineError::NotFound { entity: "campaign".into(), id })?;
        to_filtered_api_value(&admin.ctx, &json!({ "campaign": campaign, "budget": budget }), PROMO_REDACT)
    })).await
}

async fn update_campaign_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateCampaignInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("campaign", "update")?;
        let cid = CampaignId::parse(&id)?;
        let out = PromotionService::update_campaign_occ(env.store(), &env.event_sink, &admin.ctx, &cid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, PROMO_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct ExpectedVersionQuery { pub expected_version: i64 }

async fn delete_campaign_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<ExpectedVersionQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("campaign", "delete")?;
        let cid = CampaignId::parse(&id)?;
        PromotionService::soft_delete_campaign(env.store(), &env.event_sink, &admin.ctx, &cid, q.expected_version, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": cid }))
    })).await
}

#[derive(Debug, Deserialize)]
struct BudgetBody { pub expected_version: Option<i64>, #[serde(flatten)] pub budget: UpsertBudgetRequest }

async fn upsert_budget_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<BudgetBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("campaign", "update")?;
        let cid = CampaignId::parse(&id)?;
        let out = PromotionService::upsert_budget_occ(
            env.store(), &env.event_sink, &admin.ctx, &cid, body.expected_version, body.budget, env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, PROMO_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CampaignPromosBody { pub promotion_ids: Vec<String> }

async fn add_campaign_promos_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<CampaignPromosBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("campaign", "update")?;
        let cid = CampaignId::parse(&id)?;
        let pids: Vec<PromotionId> = body.promotion_ids.iter().map(|s| PromotionId::parse(s)).collect::<Result<_, _>>()?;
        let updated = PromotionService::add_promotions_to_campaign(env.store(), &env.event_sink, &admin.ctx, &cid, &pids, env.now_ms()).await?;
        Ok(json!({ "linked": updated }))
    })).await
}

async fn remove_campaign_promos_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<CampaignPromosBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("campaign", "update")?;
        let cid = CampaignId::parse(&id)?;
        let pids: Vec<PromotionId> = body.promotion_ids.iter().map(|s| PromotionId::parse(s)).collect::<Result<_, _>>()?;
        let updated = PromotionService::remove_promotions_from_campaign(env.store(), &env.event_sink, &admin.ctx, &cid, &pids, env.now_ms()).await?;
        Ok(json!({ "unlinked": updated }))
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct PromotionsQuery {
    pub q: Option<String>,
    pub status: Option<PromoStatus>,
    pub promo_type: Option<PromoType>,
    pub lane: Option<PromotionLane>,
    pub campaign_id: Option<CampaignId>,
    pub seller_id: Option<String>,
    pub is_automatic: Option<bool>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

async fn list_promotions_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PromotionsQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("promotion", "read")?;
        let filter = ListPromotionsFilter {
            q: q.q, status: q.status, promo_type: q.promo_type, lane: q.lane, campaign_id: q.campaign_id,
            seller_id: q.seller_id, is_automatic: q.is_automatic,
            limit: q.limit.unwrap_or(50).clamp(1, 200), offset: q.offset.unwrap_or(0).max(0),
        };
        let (items, total) = PromotionService::list_and_count_promotions(env.store(), &admin.ctx, filter).await?;
        to_filtered_api_value(&admin.ctx, &json!({ "items": items, "total": total }), PROMO_REDACT)
    })).await
}

fn inject_promo_defaults(obj: &mut Map<String, Value>) {
    for (k, v) in [
        ("block_quotes_and_rfp", json!(true)), ("generate_shareable_path", json!(true)),
        ("localized_labels", Value::Null), ("metadata", Value::Null),
    ] {
        obj.entry(k).or_insert(v);
    }
    if let Some(Value::Object(am)) = obj.get_mut("app_method") {
        am.entry("metadata").or_insert(Value::Null);
    }
}

async fn create_promotion_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(mut obj): Json<Map<String, Value>>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("promotion", "create")?;
        inject_promo_defaults(&mut obj);
        let req: CreatePromotionFullRequest = serde_json::from_value(Value::Object(obj))
            .map_err(|e| EngineError::Validation { code: "INVALID_PROMOTION_INPUT", message: e.to_string() })?;
        let agg = PromotionService::create_promotion_full(
            env.store(), &env.event_sink, &admin.ctx, req, env.webhook_secret.expose_secret().as_bytes(), env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &agg, PROMO_REDACT)
    })).await
}

async fn get_promotion_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("promotion", "read")?;
        let pid = PromotionId::parse(&id)?;
        let agg = PromotionService::retrieve_promotion(env.store(), &admin.ctx, &pid).await?
            .ok_or_else(|| EngineError::NotFound { entity: "promotion".into(), id })?;
        to_filtered_api_value(&admin.ctx, &agg, PROMO_REDACT)
    })).await
}

async fn update_promotion_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdatePromotionInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("promotion", "update")?;
        let pid = PromotionId::parse(&id)?;
        let out = PromotionService::update_promotion_occ(env.store(), &env.event_sink, &admin.ctx, &pid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, PROMO_REDACT)
    })).await
}

async fn delete_promotion_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<ExpectedVersionQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("promotion", "delete")?;
        let pid = PromotionId::parse(&id)?;
        PromotionService::soft_delete_promotion(env.store(), &env.event_sink, &admin.ctx, &pid, q.expected_version, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": pid }))
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct RulesQuery { pub scope: Option<RuleScope> }
async fn list_promo_rules_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<RulesQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("promotion", "read")?;
        let pid = PromotionId::parse(&id)?;
        let rules = PromotionService::list_promotion_rules(env.store(), &admin.ctx, &pid, q.scope).await?;
        to_filtered_api_value(&admin.ctx, &rules, PROMO_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct AddPromoRulesBody { pub rules: Vec<CreateRuleInput> }
async fn add_promo_rules_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<AddPromoRulesBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("promotion", "update")?;
        let pid = PromotionId::parse(&id)?;
        let rules = PromotionService::add_promotion_rules(env.store(), &env.event_sink, &admin.ctx, &pid, body.rules, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &rules, PROMO_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct UpdatePromoRulesBody { pub updates: Vec<UpdatePromotionRuleInput> }
async fn update_promo_rules_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<UpdatePromoRulesBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("promotion", "update")?;
        let pid = PromotionId::parse(&id)?;
        let rules = PromotionService::update_promotion_rules(env.store(), &env.event_sink, &admin.ctx, &pid, body.updates, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &rules, PROMO_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct RemovePromoRulesBody { pub rule_ids: Vec<String> }
async fn remove_promo_rules_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<RemovePromoRulesBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("promotion", "update")?;
        let pid = PromotionId::parse(&id)?;
        let rids: Vec<PromotionRuleId> = body.rule_ids.iter().map(|s| PromotionRuleId::parse(s)).collect::<Result<_, _>>()?;
        let removed = PromotionService::remove_promotion_rules(env.store(), &env.event_sink, &admin.ctx, &pid, &rids, env.now_ms()).await?;
        Ok(json!({ "removed": removed }))
    })).await
}

#[derive(Debug, Deserialize)]
struct CodeBatchBody {
    pub pattern: String,
    pub requested_count: i64,
    #[serde(default = "def_one_i64")]
    pub per_code_usage_limit: i64,
    #[serde(default = "def_ttl")]
    pub hold_ttl_ms: i64,
}
const fn def_one_i64() -> i64 { 1 }
const fn def_ttl() -> i64 { 900_000 }

async fn generate_code_batch_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<CodeBatchBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("promotion", "create")?;
        let pid = PromotionId::parse(&id)?;
        let req = CreateCodeBatchRequest {
            promotion_id: pid, pattern: b.pattern, requested_count: b.requested_count,
            per_code_usage_limit: b.per_code_usage_limit, hold_ttl_ms: b.hold_ttl_ms,
        };
        let batch = PromotionService::generate_code_batch(
            env.store(), &env.event_sink, &admin.ctx, req, env.webhook_secret.expose_secret().as_bytes(), &env.jwt_secret, env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &batch, PROMO_REDACT)
    })).await
}

async fn upsert_strategy_rule_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertStrategyRuleRequest>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("promotion", "update")?;
        let out = PromotionService::upsert_strategy_rule_occ(env.store(), &env.event_sink, &admin.ctx, req, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, PROMO_REDACT)
    })).await
}

async fn create_payment_quote_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreatePaymentOfferQuoteRequest>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("promotion", "create")?;
        let out = PromotionService::create_payment_offer_quote(
            env.store(), &env.event_sink, &admin.ctx, req, env.webhook_secret.expose_secret().as_bytes(), env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, PROMO_REDACT)
    })).await
}

async fn reverse_redemption_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<ReverseRedemptionRequest>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("promotion", "update")?;
        let out = PromotionService::reverse_or_cancel_redemption(env.store(), &env.event_sink, &admin.ctx, req, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, PROMO_REDACT)
    })).await
}
