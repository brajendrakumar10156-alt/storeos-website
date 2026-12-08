//! Admin Pricing Routes (`/admin/price-sets`, `/admin/price-lists`, `/admin/price-preferences`,
//! `/admin/pricing/currency-rules`, `/admin/pricing/calculate`) (`surface-commerce`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_kernel::types::{
    CompanyId, CurrencyCode, CustomerId, PriceId, PriceListId, PricePreferenceId, PriceSetId,
    ProductId, RegionId, SalesChannelId,
};
use storeos_pricing::inputs::{
    CreatePriceListInput, CreatePriceListRuleInput, CreatePriceSetInput, PriceSetFilter,
    PricingEvaluationContext, UpdatePriceListInput, UpsertCurrencyPricingRuleInput,
    UpsertPriceInput, UpsertPricePreferenceInput,
};
use storeos_pricing::models::{PriceListStatus, PriceListType};
use storeos_pricing::models_quote::{InheritanceStopLevel, RulePrecedenceMode};
use storeos_pricing::PricingService;

pub fn admin_pricing_router() -> Router<AppState> {
    Router::new()
        .route("/admin/price-sets", get(list_price_sets_handler).post(create_price_set_handler))
        .route("/admin/price-sets/{id}", get(get_price_set_handler))
        .route(
            "/admin/price-sets/{id}/prices",
            post(upsert_prices_handler).delete(delete_prices_handler),
        )
        .route("/admin/price-sets/{id}/history", get(list_price_history_handler))
        .route("/admin/price-lists", get(list_price_lists_handler).post(create_price_list_handler))
        .route(
            "/admin/price-lists/{id}",
            get(get_price_list_handler).patch(update_price_list_handler).delete(delete_price_list_handler),
        )
        .route("/admin/price-lists/{id}/prices", post(batch_price_list_prices_handler))
        .route("/admin/price-preferences", get(list_prefs_handler).put(upsert_pref_handler))
        .route("/admin/price-preferences/{id}", delete(delete_pref_handler))
        .route("/admin/pricing/currency-rules", get(list_fx_rules_handler).put(upsert_fx_rule_handler))
        .route("/admin/pricing/calculate", post(calculate_prices_handler))
}

#[derive(Debug, Default, Deserialize)]
struct PriceSetListQuery { pub with_deleted: Option<bool>, pub take: Option<u32>, pub skip: Option<u64> }

async fn list_price_sets_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PriceSetListQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("price_set", "read")?;
        let filter = PriceSetFilter {
            price_set_ids: vec![], variant_ids: vec![], with_deleted: q.with_deleted.unwrap_or(false),
            take: q.take, skip: q.skip.unwrap_or(0),
        };
        let res = PricingService::list_price_sets(env.store(), &admin.ctx, &filter).await?;
        to_filtered_api_value(&admin.ctx, &res, &[])
    })).await
}

async fn create_price_set_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreatePriceSetInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("price_set", "create")?;
        let out = PricingService::create_price_set(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn get_price_set_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("price_set", "read")?;
        let psid = PriceSetId::parse(&id)?;
        let out = PricingService::retrieve_price_set(env.store(), &admin.ctx, &psid).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct UpsertPricesBody { pub prices: Vec<UpsertPriceInput> }

async fn upsert_prices_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<UpsertPricesBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("price_set", "update")?;
        let psid = PriceSetId::parse(&id)?;
        let out = PricingService::upsert_prices(env.store(), &env.event_sink, &admin.ctx, &psid, body.prices, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct DeletePricesBody { pub price_ids: Vec<String> }

async fn delete_prices_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(_id): Path<String>, Json(body): Json<DeletePricesBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("price_set", "delete")?;
        let ids: Vec<PriceId> = body.price_ids.iter().map(|s| PriceId::parse(s)).collect::<Result<_, _>>()?;
        let count = PricingService::soft_delete_prices(env.store(), &env.event_sink, &admin.ctx, ids, env.now_ms()).await?;
        Ok(json!({ "deleted": count }))
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct HistoryQuery { pub limit: Option<i64> }

async fn list_price_history_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(q): Query<HistoryQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("price_set", "read")?;
        let psid = PriceSetId::parse(&id)?;
        let limit = q.limit.unwrap_or(50).clamp(1, 200);
        let list = PricingService::list_price_histories(env.store(), &admin.ctx, &psid, limit).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct PriceListQuery { pub active_only: Option<bool> }

async fn list_price_lists_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PriceListQuery>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("price_list", "read")?;
        let list = PricingService::list_price_lists(env.store(), &admin.ctx, q.active_only.unwrap_or(false)).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn create_price_list_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreatePriceListInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("price_list", "create")?;
        let out = PricingService::create_price_list(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn get_price_list_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("price_list", "read")?;
        let plid = PriceListId::parse(&id)?;
        let out = PricingService::retrieve_price_list(env.store(), &admin.ctx, &plid).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct UpdatePriceListBody {
    pub expected_version: i64,
    pub title: Option<String>,
    pub description: Option<String>,
    pub list_type: Option<PriceListType>,
    pub status: Option<PriceListStatus>,
    pub precedence_priority: Option<i64>,
    pub merge_allowed: Option<bool>,
    pub starts_at_ms: Option<Option<i64>>,
    pub ends_at_ms: Option<Option<i64>>,
    pub rules: Option<Vec<CreatePriceListRuleInput>>,
    pub product_ids: Option<Vec<ProductId>>,
    pub metadata: Option<Map<String, Value>>,
}

async fn update_price_list_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<UpdatePriceListBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("price_list", "update")?;
        let input = UpdatePriceListInput {
            price_list_id: PriceListId::parse(&id)?, expected_version: body.expected_version,
            title: body.title, description: body.description, list_type: body.list_type, status: body.status,
            precedence_priority: body.precedence_priority, merge_allowed: body.merge_allowed,
            starts_at_ms: body.starts_at_ms, ends_at_ms: body.ends_at_ms, rules: body.rules,
            product_ids: body.product_ids, metadata: body.metadata,
        };
        let out = PricingService::update_price_list(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn delete_price_list_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("price_list", "delete")?;
        let plid = PriceListId::parse(&id)?;
        PricingService::soft_delete_price_list(env.store(), &env.event_sink, &admin.ctx, &plid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": plid }))
    })).await
}

#[derive(Debug, Deserialize)]
struct BatchListPriceItem { pub price_set_id: String, pub price: UpsertPriceInput }
#[derive(Debug, Deserialize)]
struct BatchListPricesBody { pub items: Vec<BatchListPriceItem> }

async fn batch_price_list_prices_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<BatchListPricesBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("price_list", "update")?;
        let plid = PriceListId::parse(&id)?;
        let pairs: Vec<(PriceSetId, UpsertPriceInput)> = body.items.into_iter()
            .map(|it| Ok((PriceSetId::parse(&it.price_set_id)?, it.price)))
            .collect::<Result<_, storeos_kernel::types::EngineError>>()?;
        let upserted = PricingService::batch_upsert_price_list_prices(env.store(), &env.event_sink, &admin.ctx, &plid, pairs, env.now_ms()).await?;
        Ok(json!({ "upserted": upserted }))
    })).await
}

async fn list_prefs_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("price_preference", "read")?;
        let list = PricingService::list_price_preferences(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn upsert_pref_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertPricePreferenceInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("price_preference", "update")?;
        let out = PricingService::upsert_price_preference(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn delete_pref_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("price_preference", "delete")?;
        let ppid = PricePreferenceId::parse(&id)?;
        PricingService::soft_delete_price_preference(env.store(), &env.event_sink, &admin.ctx, &ppid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": ppid }))
    })).await
}

async fn list_fx_rules_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("currency_pricing_rule", "read")?;
        let list = PricingService::list_currency_pricing_rules(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn upsert_fx_rule_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertCurrencyPricingRuleInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("currency_pricing_rule", "update")?;
        let out = PricingService::upsert_currency_pricing_rule(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CalcEvalCtxBody {
    pub currency_code: CurrencyCode,
    #[serde(default = "default_one")]
    pub quantity: i64,
    pub region_id: Option<RegionId>,
    pub country_code: Option<String>,
    pub customer_id: Option<CustomerId>,
    #[serde(default)]
    pub customer_group_ids: Vec<String>,
    pub company_id: Option<CompanyId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub offer_id: Option<String>,
    pub product_id: Option<ProductId>,
    #[serde(default)]
    pub precedence_mode: RulePrecedenceMode,
    #[serde(default)]
    pub inheritance_stop: InheritanceStopLevel,
    pub active_tax_bps: Option<i64>,
    pub default_tax_bps: Option<i64>,
    #[serde(default)]
    pub custom_attributes: Map<String, Value>,
    #[serde(default)]
    pub enforce_max_discount_guard: bool,
    #[serde(default)]
    pub enforce_below_cost_guard: bool,
}
const fn default_one() -> i64 { 1 }

#[derive(Debug, Deserialize)]
struct CalculatePricesBody { pub price_set_ids: Vec<String>, pub eval_ctx: CalcEvalCtxBody }

async fn calculate_prices_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<CalculatePricesBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    exec_json(&state, req_id, StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("price_set", "read")?;
        let ids: Vec<PriceSetId> = body.price_set_ids.iter().map(|s| PriceSetId::parse(s)).collect::<Result<_, _>>()?;
        let eval_ctx = PricingEvaluationContext {
            currency_code: body.eval_ctx.currency_code, quantity: body.eval_ctx.quantity,
            region_id: body.eval_ctx.region_id, country_code: body.eval_ctx.country_code,
            customer_id: body.eval_ctx.customer_id, customer_group_ids: body.eval_ctx.customer_group_ids,
            company_id: body.eval_ctx.company_id, sales_channel_id: body.eval_ctx.sales_channel_id,
            offer_id: body.eval_ctx.offer_id, product_id: body.eval_ctx.product_id,
            precedence_mode: body.eval_ctx.precedence_mode, inheritance_stop: body.eval_ctx.inheritance_stop,
            active_tax_bps: body.eval_ctx.active_tax_bps, default_tax_bps: body.eval_ctx.default_tax_bps,
            custom_attributes: body.eval_ctx.custom_attributes,
            enforce_max_discount_guard: body.eval_ctx.enforce_max_discount_guard,
            enforce_below_cost_guard: body.eval_ctx.enforce_below_cost_guard,
        };
        let out = PricingService::calculate_prices(
            env.store(), &admin.ctx, ids, &eval_ctx, None, Some(env.jwt_secret.expose_secret().as_bytes()), env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}
