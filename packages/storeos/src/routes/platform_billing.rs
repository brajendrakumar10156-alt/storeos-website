//! Super-Admin SaaS Billing, Controls, Plans, Tenant Lifecycle, Partners & `194-O` Payouts.

use crate::gateway::auth_extractors_ops::PlatformAdminCtx;
use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse};
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::Map;
use std::collections::BTreeMap;
use storeos_kernel::types::{CurrencyCode, Paise, ShopId};
use storeos_mod_common::BillingInterval;
use storeos_platform_billing::{
    CreatePayoutBatchInput, CreatePlatformPlanInput, PlatformBillingService, PlatformCryptoKeys,
    PlatformFeeMode, RegisterLdcInput, RegisterPlatformPartnerInput, StartTenantSubscriptionInput,
    UpsertGlobalControlsInput,
};

pub fn platform_billing_router() -> Router<AppState> {
    Router::new()
        .route(
            "/platform/controls",
            get(get_controls_handler).put(update_controls_handler),
        )
        .route(
            "/platform/plans",
            get(list_plans_handler).post(create_plan_handler),
        )
        .route(
            "/platform/tenants/{shop_id}/subscribe",
            post(subscribe_tenant_handler),
        )
        .route(
            "/platform/tenants/{shop_id}/unhalt",
            post(unhalt_tenant_handler),
        )
        .route("/platform/partners", post(register_partner_handler))
        .route("/platform/payouts/ldc", post(register_ldc_handler))
        .route("/platform/payouts", post(create_payout_batch_handler))
}

async fn get_controls_handler(State(state): State<AppState>, plat: PlatformAdminCtx) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let ctrl =
                    PlatformBillingService::get_global_controls(env.billing(), &plat.ctx, env.now_ms())
                        .await?;
                to_filtered_api_value(&plat.ctx, &ctrl, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn update_controls_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Json(input): Json<UpsertGlobalControlsInput>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let ctrl = PlatformBillingService::update_global_controls(
                    env.billing(),
                    &env.event_sink,
                    &plat.ctx,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &ctrl, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn list_plans_handler(State(state): State<AppState>, plat: PlatformAdminCtx) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                plat.guard_platform_read("platform_plan", "read")?;
                let pg = PlatformBillingService::list_plans(
                    env.billing(),
                    false,
                    false,
                    None,
                    Some(50),
                    Some(0),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &pg, &[])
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
struct CreatePlanBody {
    pub plan_key: String,
    pub display_name: String,
    pub price_minor: i64,
    pub platform_fee_bps: Option<u32>,
}

async fn create_plan_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Json(body): Json<CreatePlanBody>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let plan = PlatformBillingService::create_plan(
                    env.billing(),
                    &env.event_sink,
                    &plat.ctx,
                    CreatePlatformPlanInput {
                        plan_key: body.plan_key,
                        display_name: body.display_name,
                        description: None,
                        sort_order: Some(1),
                        is_active: Some(true),
                        is_public: Some(true),
                        is_legacy_only: Some(false),
                        billing_interval: BillingInterval::Month,
                        interval_count: 1,
                        follow_calendar_months: false,
                        anchor_day_policy: None,
                        custom_anchor_day: None,
                        trial_days: Some(14),
                        trial_requires_mandate: false,
                        intro_price_minor: None,
                        intro_cycles: None,
                        grace_period_days: Some(3),
                        max_dunning_attempts: Some(3),
                        require_rbi_pre_debit: Some(false),
                        pre_debit_lead_hours: None,
                        auto_debit_afa_limit_minor: None,
                        default_currency: CurrencyCode::INR,
                        price_minor: Paise(body.price_minor),
                        prices: BTreeMap::new(),
                        sac_code: None,
                        gst_rate_bps: Some(1800),
                        tax_inclusive: Some(false),
                        platform_fee_mode: Some(PlatformFeeMode::PercentBps),
                        platform_fee_bps: Some(body.platform_fee_bps.unwrap_or(200)),
                        platform_fee_flat_minor: None,
                        platform_fee_min_minor: None,
                        platform_fee_max_minor: None,
                        platform_fee_tiers: vec![],
                        max_staff: None,
                        max_products: None,
                        max_locations: None,
                        max_custom_domains: None,
                        max_webhooks: None,
                        b2_storage_quota_bytes: None,
                        max_single_video_bytes: None,
                        d1_storage_quota_bytes: None,
                        d1_monthly_writes_limit: None,
                        ai_monthly_builds_limit: None,
                        ai_monthly_tokens_limit: None,
                        api_rpm_limit: None,
                        api_monthly_requests_limit: None,
                        emails_monthly_limit: None,
                        feature_flags: BTreeMap::new(),
                        custom_quotas: BTreeMap::new(),
                        overage_rates: BTreeMap::new(),
                        metadata: Map::new(),
                    },
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &plan, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn subscribe_tenant_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Path(shop_id): Path<String>,
    Json(mut input): Json<StartTenantSubscriptionInput>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                input.shop_id = ShopId::parse(&shop_id)?;
                let keys = PlatformCryptoKeys {
                    master_seal_key: env.webhook_secret.clone(),
                    hmac_index_key: env.jwt_secret.clone(),
                };
                let outcome = PlatformBillingService::start_tenant_subscription(
                    env.billing(),
                    Some(env.store()),
                    &env.event_sink,
                    &plat.ctx,
                    &keys,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &outcome, &[])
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
struct UnhaltTenantBody {
    pub expected_version: i64,
    pub reason: String,
    pub extend_grace_days: Option<u32>,
}

async fn unhalt_tenant_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Path(shop_id): Path<String>,
    Json(body): Json<UnhaltTenantBody>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let sid = ShopId::parse(&shop_id)?;
                let sub = PlatformBillingService::unhalt_tenant(
                    env.billing(),
                    Some(env.store()),
                    &env.event_sink,
                    &plat.ctx,
                    &sid,
                    body.expected_version,
                    &body.reason,
                    body.extend_grace_days,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &sub, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn register_partner_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Json(input): Json<RegisterPlatformPartnerInput>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let keys = PlatformCryptoKeys {
                    master_seal_key: env.webhook_secret.clone(),
                    hmac_index_key: env.jwt_secret.clone(),
                };
                let p = PlatformBillingService::register_platform_partner(
                    env.billing(),
                    &env.event_sink,
                    &plat.ctx,
                    &keys,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &p, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn register_ldc_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Json(input): Json<RegisterLdcInput>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let ldc = PlatformBillingService::register_ldc(
                    env.billing(),
                    &env.event_sink,
                    &plat.ctx,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &ldc, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn create_payout_batch_handler(
    State(state): State<AppState>,
    plat: PlatformAdminCtx,
    Json(input): Json<CreatePayoutBatchInput>,
) -> Response {
    let req_id = plat.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let b = PlatformBillingService::create_payout_batch(
                    env.billing(),
                    &env.event_sink,
                    &plat.ctx,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&plat.ctx, &b, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
