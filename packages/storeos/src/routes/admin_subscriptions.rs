//! Admin Subscriptions & Mandates Routes (`surface-billing-ops`).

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
use serde_json::{json, Map};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, Paise, ProductId, SecretString, SubscriptionId,
    SubscriptionMandateId, SubscriptionPlanId, VariantId,
};
use storeos_mod_common::{AnchorDayPolicy, BillingInterval};
use storeos_subscription::{
    CancelSubscriptionInput, CreatePlanInput, InvoiceTiming, MandateKind, MandateUsageMode,
    PauseSubscriptionInput, PlanKind, RegisterMandateInput, SubscriptionCryptoKeys,
    SubscriptionFilter, SubscriptionPlanFilter, SubscriptionService, UpdatePlanInput,
};

const SUB_REDACT: &[&str] = &[
    "provider_mandate_token", "provider_mandate_token_sealed", "sealed_token",
];

pub fn admin_subscriptions_router() -> Router<AppState> {
    Router::new()
        .route("/admin/subscriptions/plans", get(list_sub_plans_handler).post(create_sub_plan_handler))
        .route("/admin/subscriptions/plans/{id}", get(get_sub_plan_handler).patch(update_sub_plan_handler))
        .route("/admin/subscriptions", get(list_subs_handler))
        .route("/admin/subscriptions/heatmap", get(subs_overview_heatmap_handler))
        .route("/admin/subscriptions/{id}", get(get_sub_handler))
        .route("/admin/subscriptions/{id}/heatmap", get(get_sub_heatmap_handler))
        .route("/admin/subscriptions/{id}/pause", post(pause_sub_handler))
        .route("/admin/subscriptions/{id}/resume", post(resume_sub_handler))
        .route("/admin/subscriptions/{id}/skip", post(skip_sub_handler))
        .route("/admin/subscriptions/{id}/cancel", post(cancel_sub_handler))
        .route("/admin/subscriptions/{id}/cycles", get(list_sub_cycles_handler))
        .route("/admin/subscriptions/{id}/invoices", get(list_sub_invoices_handler))
        .route("/admin/subscriptions/{id}/events", get(list_sub_events_handler))
        .route("/admin/subscriptions/mandates", post(register_mandate_handler))
        .route("/admin/subscriptions/customers/{id}/mandates", get(list_cust_mandates_handler))
        .route("/admin/subscriptions/mandates/{id}/activate", post(activate_mandate_handler))
        .route("/admin/subscriptions/mandates/{id}/revoke", post(revoke_mandate_handler))
}

fn sub_keys(env: &crate::state::LocalEnv) -> SubscriptionCryptoKeys {
    SubscriptionCryptoKeys { master_seal_key: env.webhook_secret.clone(), hmac_index_key: env.jwt_secret.clone() }
}

#[derive(Debug, Default, Deserialize)]
struct PlanFilterQ { pub active_only: Option<bool>, pub plan_kind: Option<PlanKind>, pub take: Option<u32>, pub skip: Option<u64> }

async fn list_sub_plans_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PlanFilterQ>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let f = SubscriptionPlanFilter { active_only: q.active_only, plan_kind: q.plan_kind, take: q.take, skip: q.skip.unwrap_or(0) };
        let res = SubscriptionService::list_plans(env.store(), &admin.ctx, &f).await?;
        to_filtered_api_value(&admin.ctx, &res, SUB_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CreatePlanBody {
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub plan_kind: Option<PlanKind>,
    pub is_public: Option<bool>,
    pub billing_interval: BillingInterval,
    #[serde(default = "def_one_u32")]
    pub interval_count: u32,
    #[serde(default)]
    pub follow_calendar_months: bool,
    pub anchor_day_policy: Option<AnchorDayPolicy>,
    pub custom_anchor_day: Option<u8>,
    pub invoice_timing: Option<InvoiceTiming>,
    pub days_before_start: Option<u32>,
    pub is_prepaid: Option<bool>,
    pub currency_code: CurrencyCode,
    pub base_amount_minor: Paise,
    pub setup_fee_minor: Option<Paise>,
    pub trial_days: Option<u32>,
    pub primary_product_id: Option<ProductId>,
    pub primary_variant_id: Option<VariantId>,
}
const fn def_one_u32() -> u32 { 1 }

async fn create_sub_plan_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<CreatePlanBody>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let input = CreatePlanInput {
            slug: b.slug, name: b.name, description: b.description, plan_kind: b.plan_kind, is_public: b.is_public,
            billing_interval: b.billing_interval, interval_count: b.interval_count,
            follow_calendar_months: b.follow_calendar_months, anchor_day_policy: b.anchor_day_policy,
            custom_anchor_day: b.custom_anchor_day, invoice_timing: b.invoice_timing, days_before_start: b.days_before_start,
            is_prepaid: b.is_prepaid, currency_code: b.currency_code, base_amount_minor: b.base_amount_minor,
            setup_fee_minor: b.setup_fee_minor, trial_days: b.trial_days, trial_requires_mandate: None,
            subscribe_discount_bps: None, min_cycles: None, max_cycles: None, primary_product_id: b.primary_product_id,
            primary_variant_id: b.primary_variant_id, hsn_sac_code: None, gst_rate_bps: None, tax_inclusive: None,
            max_dunning_attempts: None, grace_period_days: None, days_until_due: None, cancel_after_grace: None,
            late_fee_bps: None, require_rbi_pre_debit_notice: None, pre_debit_lead_hours: None,
            auto_debit_afa_limit_minor: None, max_late_catchup_cycles: None, pause_max_days: None,
            allow_buyer_pause: None, allow_buyer_skip: None, allow_buyer_plan_switch: None,
            items: vec![], metadata: Map::new(),
        };
        let p = SubscriptionService::create_plan(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &p, SUB_REDACT)
    })).await
}

async fn get_sub_plan_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pid = SubscriptionPlanId::parse(&id)?;
        let p = SubscriptionService::retrieve_plan(env.store(), &admin.ctx, &pid).await?;
        to_filtered_api_value(&admin.ctx, &p, SUB_REDACT)
    })).await
}

async fn update_sub_plan_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdatePlanInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pid = SubscriptionPlanId::parse(&id)?;
        let p = SubscriptionService::update_plan(env.store(), &env.event_sink, &admin.ctx, &pid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &p, SUB_REDACT)
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct SubFilterQ { pub customer_id: Option<CustomerId>, pub plan_id: Option<SubscriptionPlanId>, pub status: Option<String>, pub take: Option<u32>, pub skip: Option<u64> }

async fn list_subs_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<SubFilterQ>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let f = SubscriptionFilter { customer_id: q.customer_id, plan_id: q.plan_id, status: q.status, take: q.take, skip: q.skip.unwrap_or(0) };
        let res = SubscriptionService::list_subscriptions(env.store(), &admin.ctx, &f).await?;
        to_filtered_api_value(&admin.ctx, &res, SUB_REDACT)
    })).await
}

async fn subs_overview_heatmap_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pg = SubscriptionService::list_subscriptions(env.store(), &admin.ctx, &SubscriptionFilter { take: Some(50), ..Default::default() }).await?;
        let mut cells = Vec::new();
        for s in &pg.items {
            if let Ok(c) = SubscriptionService::get_subscription_heatmap(env.store(), &admin.ctx, &s.id, env.now_ms()).await {
                cells.push(json!({ "subscription_id": s.id, "cells": c }));
            }
        }
        Ok(json!({ "subscriptions_count": pg.count, "items": cells }))
    })).await
}

async fn get_sub_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let s = SubscriptionService::retrieve_subscription(env.store(), &admin.ctx, &sid).await?;
        to_filtered_api_value(&admin.ctx, &s, SUB_REDACT)
    })).await
}

async fn get_sub_heatmap_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let c = SubscriptionService::get_subscription_heatmap(env.store(), &admin.ctx, &sid, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &c, SUB_REDACT)
    })).await
}

async fn pause_sub_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<PauseSubscriptionInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let s = SubscriptionService::pause_subscription(env.store(), &env.event_sink, &admin.ctx, &sid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &s, SUB_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct VerBody { pub expected_version: i64 }

async fn resume_sub_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<VerBody>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let s = SubscriptionService::resume_subscription(env.store(), &env.event_sink, &admin.ctx, &sid, b.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &s, SUB_REDACT)
    })).await
}

async fn skip_sub_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<VerBody>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let s = SubscriptionService::skip_next_cycle(env.store(), &env.event_sink, &admin.ctx, &sid, b.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &s, SUB_REDACT)
    })).await
}

async fn cancel_sub_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<CancelSubscriptionInput>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let s = SubscriptionService::cancel_subscription(env.store(), &env.event_sink, &admin.ctx, &sid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &s, SUB_REDACT)
    })).await
}

async fn list_sub_cycles_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let res = SubscriptionService::list_subscription_cycles(env.store(), &admin.ctx, &sid).await?;
        to_filtered_api_value(&admin.ctx, &res, SUB_REDACT)
    })).await
}

async fn list_sub_invoices_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let res = SubscriptionService::list_subscription_invoices(env.store(), &admin.ctx, &sid).await?;
        to_filtered_api_value(&admin.ctx, &res, SUB_REDACT)
    })).await
}

async fn list_sub_events_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = SubscriptionId::parse(&id)?;
        let res = SubscriptionService::list_subscription_events(env.store(), &admin.ctx, &sid).await?;
        to_filtered_api_value(&admin.ctx, &res, SUB_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct RegisterMandateBody {
    pub customer_id: CustomerId,
    pub provider_id: String,
    pub mandate_kind: MandateKind,
    #[serde(default)]
    pub usage_mode: MandateUsageMode,
    pub provider_mandate_ref: String,
    pub provider_mandate_token: String,
    pub provider_customer_id: Option<String>,
    pub masked_instrument: String,
    pub currency_code: CurrencyCode,
    pub max_amount_minor: Paise,
    pub frequency_hint: Option<String>,
    pub valid_until_ms: Option<i64>,
    #[serde(default)]
    pub activate_immediately: bool,
}

async fn register_mandate_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Json(b): Json<RegisterMandateBody>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let keys = sub_keys(&env);
        let input = RegisterMandateInput {
            customer_id: b.customer_id, provider_id: b.provider_id, mandate_kind: b.mandate_kind,
            usage_mode: b.usage_mode, provider_mandate_ref: b.provider_mandate_ref,
            provider_mandate_token: SecretString::new(b.provider_mandate_token),
            provider_customer_id: b.provider_customer_id.map(SecretString::new),
            masked_instrument: b.masked_instrument, currency_code: b.currency_code, max_amount_minor: b.max_amount_minor,
            frequency_hint: b.frequency_hint, valid_until_ms: b.valid_until_ms, customer_ip: None,
            activate_immediately: b.activate_immediately, metadata: Map::new(),
        };
        let m = SubscriptionService::register_mandate(env.store(), &env.event_sink, &admin.ctx, &keys, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &m, SUB_REDACT)
    })).await
}

async fn list_cust_mandates_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cid = CustomerId::parse(&id)?;
        let res = SubscriptionService::list_customer_mandates(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &res, SUB_REDACT)
    })).await
}

async fn activate_mandate_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<VerBody>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mid = SubscriptionMandateId::parse(&id)?;
        let m = SubscriptionService::activate_mandate(env.store(), &env.event_sink, &admin.ctx, &mid, b.expected_version, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &m, SUB_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct RevokeMandateBody { pub expected_version: i64, pub reason: Option<String> }

async fn revoke_mandate_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(b): Json<RevokeMandateBody>) -> Response {
    exec_json(&state, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mid = SubscriptionMandateId::parse(&id)?;
        let m = SubscriptionService::revoke_mandate(env.store(), &env.event_sink, &admin.ctx, &mid, b.expected_version, b.reason, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &m, SUB_REDACT)
    })).await
}
