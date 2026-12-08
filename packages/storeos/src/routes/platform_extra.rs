//! Extra Platform Billing & SaaS Operations Routes (`surface-billing-ops`).

use crate::gateway::auth_extractors_ops::PlatformAdminCtx;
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
use std::collections::BTreeMap;
use storeos_kernel::types::{
    CurrencyCode, EngineError, Paise, PlatformMandateId, ShopId,
};
use storeos_mod_common::BillingInterval;
use storeos_platform_billing::{
    CreatePlatformCouponInput, IssueCreditNoteInput, PlatformBillingService,
    PlatformCouponDiscountKind, PlatformCryptoKeys, PlatformCurrencyPriceEntry, PlatformFeeMode,
    PlatformFeeScope, PlatformFeeTierSlab, PlatformMandateKind, RecordOrderFeeInput,
    RecordPayoutOutcomeInput, RegisterPlatformMandateInput, ResourceOverageRateSpec,
    ReverseOrderFeeInput, SwitchTenantPlanInput, UpdateEntitlementOverridesInput,
    UpdatePlatformPlanInput, UpsertPlatformFeeRuleInput,
};

const PB_REDACT: &[&str] = &[
    "raw_mandate_token", "token_sealed", "customer_id_sealed", "ref_hmac", "pan_hmac",
    "payout_account_sealed",
];

pub fn platform_extra_router() -> Router<AppState> {
    Router::new()
        .route("/platform/plans", axum::routing::patch(update_plan_h))
        .route("/platform/plans/{plan_key}/versions/{version}", get(get_plan_version_h))
        .route("/platform/plans/seed-presets", post(seed_presets_h))
        .route("/platform/coupons", post(create_coupon_h))
        .route("/platform/mandates", post(register_mandate_h))
        .route("/platform/mandates/{shop_id}", get(list_mandates_h))
        .route("/platform/mandates/{id}/activate", post(activate_mandate_h))
        .route("/platform/mandates/{id}/revoke", post(revoke_mandate_h))
        .route("/platform/tenants/{shop_id}/switch-estimate", post(switch_estimate_h))
        .route("/platform/tenants/{shop_id}/switch-plan", post(switch_plan_h))
        .route("/platform/tenants/{shop_id}/overrides", axum::routing::put(update_overrides_h))
        .route("/platform/tenants/{shop_id}/cancel", post(cancel_sub_h))
        .route("/platform/fee-rules", post(upsert_fee_rule_h))
        .route("/platform/fees/record", post(record_fee_h))
        .route("/platform/fees/reverse", post(reverse_fee_h))
        .route("/platform/payouts/outcome", post(record_payout_outcome_h))
        .route("/platform/credit-notes", post(issue_credit_note_h))
        .route("/platform/analytics/revenue-snapshot", post(revenue_snapshot_h))
        .route("/platform/wallets/{shop_id}", get(get_wallet_h))
        .route("/platform/billing-sweep", post(billing_sweep_h))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpdatePlanReq {
    plan_key: String, display_name: Option<String>, description: Option<Option<String>>,
    sort_order: Option<i64>, is_active: Option<bool>, is_public: Option<bool>,
    is_legacy_only: Option<bool>, bump_version: bool, price_minor: Option<Paise>,
    prices: Option<BTreeMap<String, PlatformCurrencyPriceEntry>>, max_staff: Option<i64>,
    max_products: Option<i64>, max_custom_domains: Option<i64>, ai_monthly_builds_limit: Option<i64>,
    ai_monthly_tokens_limit: Option<i64>, custom_quotas: Option<BTreeMap<String, i64>>,
    feature_flags: Option<BTreeMap<String, bool>>,
    overage_rates: Option<BTreeMap<String, ResourceOverageRateSpec>>,
    platform_fee_bps: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct CreateCouponReq {
    code: String, discount_kind: PlatformCouponDiscountKind, value: i64,
    #[serde(default)] currency_code: Option<CurrencyCode>, #[serde(default)] max_discount_minor: Option<Paise>,
    #[serde(default)] duration_cycles: Option<u32>, #[serde(default)] stack_with_intro: bool,
    #[serde(default)] max_redemptions: Option<u32>, #[serde(default)] eligible_plan_keys: Vec<String>,
    #[serde(default)] partner_id: Option<storeos_kernel::types::PlatformPartnerId>,
    #[serde(default)] valid_from_ms: Option<i64>, #[serde(default)] valid_until_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct RegisterMandateReq {
    shop_id: ShopId, provider_id: String, mandate_kind: PlatformMandateKind,
    raw_mandate_ref: String, raw_mandate_token: String, #[serde(default)] raw_provider_customer_id: Option<String>,
    masked_instrument: String, currency_code: CurrencyCode, max_amount_minor: Paise,
    #[serde(default)] valid_until_ms: Option<i64>, #[serde(default)] activate_immediately: bool,
    #[serde(default)] metadata: Map<String, Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MandateVersionReq { shop_id: Option<ShopId>, expected_version: Option<i64>, reason: Option<String> }

#[derive(Debug, Deserialize)]
struct SwitchEstReq { target_plan_key: String, #[serde(default)] target_plan_version: Option<i64>, #[serde(default)] switch_at_ms: Option<i64> }

#[derive(Debug, Deserialize)]
struct SwitchPlanReq {
    expected_version: i64, target_plan_key: String, #[serde(default)] target_plan_version: Option<i64>,
    #[serde(default)] override_price_minor: Option<Paise>, #[serde(default)] switch_at_ms: Option<i64>,
    #[serde(default)] allow_over_limit_downgrade: bool, #[serde(default)] immediate_charge_settled: bool,
    #[serde(default)] payment_ref: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CancelSubReq { expected_version: Option<i64>, at_period_end: bool, reason: Option<String> }

#[derive(Debug, Deserialize)]
struct FeeRuleReq {
    scope_kind: PlatformFeeScope, #[serde(default)] shop_id: Option<ShopId>, #[serde(default)] plan_key: Option<String>,
    #[serde(default)] gateway_id: Option<String>, #[serde(default)] priority: i64, fee_mode: PlatformFeeMode,
    #[serde(default)] fee_bps: u32, #[serde(default)] flat_minor: Paise,
    #[serde(default)] min_fee_minor: Option<Paise>, #[serde(default)] max_fee_minor: Option<Paise>,
    #[serde(default)] tiers: Vec<PlatformFeeTierSlab>, currency_code: CurrencyCode,
    #[serde(default)] basis_include_tax: bool, #[serde(default)] basis_include_shipping: bool,
    #[serde(default)] promo_bearer: Option<String>, #[serde(default)] fee_gst_rate_bps: u32,
}

#[derive(Debug, Deserialize)]
struct RecordFeeReq {
    shop_id: ShopId, order_id: String, #[serde(default)] gateway_id: Option<String>,
    #[serde(default)] partner_id: Option<storeos_kernel::types::PlatformPartnerId>,
    #[serde(default)] entry_kind: Option<String>, currency_code: CurrencyCode,
    item_subtotal_minor: Paise, #[serde(default)] tax_minor: Paise, #[serde(default)] shipping_minor: Paise,
    #[serde(default)] platform_promo_discount_minor: Paise, #[serde(default = "def_one")] qty: i64,
    #[serde(default)] fx_rate_bps: Option<u32>, #[serde(default)] partner_share_bps_override: Option<u32>,
    idempotency_key: String,
}
fn def_one() -> i64 { 1 }

#[derive(Debug, Deserialize)]
struct SnapshotReq { #[serde(default = "def_inr")] currency_code: CurrencyCode }
fn def_inr() -> CurrencyCode { CurrencyCode::INR }

fn pb_keys(env: &crate::state::LocalEnv) -> PlatformCryptoKeys {
    PlatformCryptoKeys { master_seal_key: env.webhook_secret.clone(), hmac_index_key: env.jwt_secret.clone() }
}

async fn update_plan_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<UpdatePlanReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpdatePlatformPlanInput {
            plan_key: req.plan_key, display_name: req.display_name, description: req.description, sort_order: req.sort_order,
            is_active: req.is_active, is_public: req.is_public, is_legacy_only: req.is_legacy_only, bump_version: req.bump_version,
            price_minor: req.price_minor, prices: req.prices, max_staff: req.max_staff, max_products: req.max_products,
            max_custom_domains: req.max_custom_domains, ai_monthly_builds_limit: req.ai_monthly_builds_limit,
            ai_monthly_tokens_limit: req.ai_monthly_tokens_limit, custom_quotas: req.custom_quotas,
            feature_flags: req.feature_flags, overage_rates: req.overage_rates,
            platform_fee_bps: req.platform_fee_bps,
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::update_plan(env.billing(), &env.event_sink, &plat.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn get_plan_version_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path((plan_key, version)): Path<(String, i64)>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let out = PlatformBillingService::get_plan_version(env.billing(), &plat.ctx, &plan_key, version).await?
            .ok_or_else(|| EngineError::NotFound { entity: "platform_plan".into(), id: format!("{plan_key}:v{version}") })?;
        to_filtered_api_value(&plat.ctx, &out, &[])
    })).await
}

async fn seed_presets_h(State(s): State<AppState>, plat: PlatformAdminCtx) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let _ = BillingInterval::Month;
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::seed_optional_presets_if_empty(env.billing(), &env.event_sink, &plat.ctx, env.now_ms()).await?, &[])
    })).await
}

async fn create_coupon_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<CreateCouponReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreatePlatformCouponInput {
            code: req.code, discount_kind: req.discount_kind, value: req.value, currency_code: req.currency_code,
            max_discount_minor: req.max_discount_minor, duration_cycles: req.duration_cycles, stack_with_intro: req.stack_with_intro,
            max_redemptions: req.max_redemptions, eligible_plan_keys: req.eligible_plan_keys, partner_id: req.partner_id,
            valid_from_ms: req.valid_from_ms, valid_until_ms: req.valid_until_ms,
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::create_coupon(env.billing(), &env.event_sink, &plat.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn register_mandate_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<RegisterMandateReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let keys = pb_keys(&env);
        let inp = RegisterPlatformMandateInput {
            shop_id: req.shop_id, provider_id: req.provider_id, mandate_kind: req.mandate_kind,
            raw_mandate_ref: req.raw_mandate_ref, raw_mandate_token: req.raw_mandate_token,
            raw_provider_customer_id: req.raw_provider_customer_id, masked_instrument: req.masked_instrument,
            currency_code: req.currency_code, max_amount_minor: req.max_amount_minor, valid_until_ms: req.valid_until_ms,
            activate_immediately: req.activate_immediately, metadata: req.metadata,
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::register_mandate(env.billing(), &env.event_sink, &plat.ctx, &keys, inp, env.now_ms()).await?, PB_REDACT)
    })).await
}

async fn list_mandates_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(shop_id): Path<String>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = ShopId::parse(&shop_id)?;
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::list_mandates(env.billing(), &plat.ctx, &sid).await?, PB_REDACT)
    })).await
}

async fn activate_mandate_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(id): Path<String>, body: Option<Json<MandateVersionReq>>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mid = PlatformMandateId::parse(&id)?;
        let req = body.map(|b| b.0).unwrap_or_default();
        let row = env.billing().query_one_opt("SELECT shop_id, version FROM platform_mandates WHERE id = ? LIMIT 1", vec![(&mid).into()]).await?;
        let sid = match req.shop_id {
            Some(s) => s,
            None => ShopId::parse(row.as_ref().and_then(|r| r.get("shop_id").and_then(Value::as_str)).unwrap_or(plat.ctx.shop_id.as_str()))?,
        };
        let ver = req.expected_version.unwrap_or_else(|| row.as_ref().and_then(|r| r.get("version").and_then(Value::as_i64)).unwrap_or(1));
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::activate_mandate(env.billing(), &env.event_sink, &plat.ctx, &sid, &mid, ver, env.now_ms()).await?, PB_REDACT)
    })).await
}

async fn revoke_mandate_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(id): Path<String>, body: Option<Json<MandateVersionReq>>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mid = PlatformMandateId::parse(&id)?;
        let req = body.map(|b| b.0).unwrap_or_default();
        let ver = match req.expected_version {
            Some(v) => v,
            None => {
                let row = env.billing().query_one_opt("SELECT version FROM platform_mandates WHERE id = ? LIMIT 1", vec![(&mid).into()]).await?;
                row.and_then(|r| r.get("version").and_then(Value::as_i64)).unwrap_or(1)
            }
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::revoke_mandate(env.billing(), &env.event_sink, &plat.ctx, &mid, ver, req.reason, env.now_ms()).await?, PB_REDACT)
    })).await
}

async fn switch_estimate_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(shop_id): Path<String>, Json(req): Json<SwitchEstReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = ShopId::parse(&shop_id)?;
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::preview_plan_switch_estimate(env.billing(), &plat.ctx, &sid, &req.target_plan_key, req.target_plan_version, req.switch_at_ms.unwrap_or(env.now_ms())).await?, &[])
    })).await
}

async fn switch_plan_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(shop_id): Path<String>, Json(req): Json<SwitchPlanReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = ShopId::parse(&shop_id)?;
        let inp = SwitchTenantPlanInput {
            shop_id: sid, expected_version: req.expected_version, target_plan_key: req.target_plan_key,
            target_plan_version: req.target_plan_version, override_price_minor: req.override_price_minor,
            switch_at_ms: req.switch_at_ms.unwrap_or(env.now_ms()), allow_over_limit_downgrade: req.allow_over_limit_downgrade,
            immediate_charge_settled: req.immediate_charge_settled, payment_ref: req.payment_ref,
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::switch_tenant_plan(env.billing(), Some(env.store()), &env.event_sink, &plat.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OverridesReq {
    shop_id: Option<ShopId>, extra_staff: Option<i64>, extra_products: Option<i64>,
    extra_locations: Option<i64>, extra_custom_domains: Option<i64>, extra_webhooks: Option<i64>,
    extra_b2_bytes: Option<i64>, extra_d1_writes: Option<i64>, extra_ai_builds: Option<i64>,
    extra_ai_tokens: Option<i64>, custom_quotas: Option<BTreeMap<String, i64>>,
    feature_overrides: Option<BTreeMap<String, bool>>, override_gmv_fee_bps: Option<Option<u32>>,
    flex_overage_enabled: Option<bool>, flex_overage_cap_minor: Option<Paise>,
    allow_overage_from_wallet: Option<bool>, no_dunning_followup: Option<bool>,
}

async fn update_overrides_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(shop_id): Path<String>, Json(req): Json<OverridesReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpdateEntitlementOverridesInput {
            shop_id: ShopId::parse(&shop_id)?, extra_staff: req.extra_staff, extra_products: req.extra_products,
            extra_locations: req.extra_locations, extra_custom_domains: req.extra_custom_domains,
            extra_webhooks: req.extra_webhooks, extra_b2_bytes: req.extra_b2_bytes,
            extra_d1_writes: req.extra_d1_writes, extra_ai_builds: req.extra_ai_builds,
            extra_ai_tokens: req.extra_ai_tokens, custom_quotas: req.custom_quotas,
            feature_overrides: req.feature_overrides, override_gmv_fee_bps: req.override_gmv_fee_bps,
            flex_overage_enabled: req.flex_overage_enabled, flex_overage_cap_minor: req.flex_overage_cap_minor,
            allow_overage_from_wallet: req.allow_overage_from_wallet, no_dunning_followup: req.no_dunning_followup,
        };
        let _ = req.shop_id;
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::update_entitlement_overrides(env.billing(), &env.event_sink, &plat.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn cancel_sub_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(shop_id): Path<String>, body: Option<Json<CancelSubReq>>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = ShopId::parse(&shop_id)?;
        let req = body.map(|b| b.0).unwrap_or_default();
        let ver = match req.expected_version {
            Some(v) => v,
            None => {
                let row = env.billing().query_one_opt("SELECT version FROM tenant_platform_subscriptions WHERE shop_id = ? LIMIT 1", vec![(&sid).into()]).await?;
                row.and_then(|r| r.get("version").and_then(Value::as_i64)).unwrap_or(1)
            }
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::cancel_tenant_subscription(env.billing(), Some(env.store()), &env.event_sink, &plat.ctx, &sid, ver, req.at_period_end, req.reason, env.now_ms()).await?, &[])
    })).await
}

async fn upsert_fee_rule_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<FeeRuleReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpsertPlatformFeeRuleInput {
            scope_kind: req.scope_kind, shop_id: req.shop_id, plan_key: req.plan_key, gateway_id: req.gateway_id,
            priority: req.priority, fee_mode: req.fee_mode, fee_bps: req.fee_bps, flat_minor: req.flat_minor,
            min_fee_minor: req.min_fee_minor, max_fee_minor: req.max_fee_minor, tiers: req.tiers, currency_code: req.currency_code,
            basis_include_tax: req.basis_include_tax, basis_include_shipping: req.basis_include_shipping,
            promo_bearer: req.promo_bearer, fee_gst_rate_bps: req.fee_gst_rate_bps,
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::upsert_fee_rule(env.billing(), &env.event_sink, &plat.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn record_fee_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<RecordFeeReq>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = RecordOrderFeeInput {
            shop_id: req.shop_id, order_id: req.order_id, gateway_id: req.gateway_id, partner_id: req.partner_id,
            entry_kind: req.entry_kind, currency_code: req.currency_code, item_subtotal_minor: req.item_subtotal_minor,
            tax_minor: req.tax_minor, shipping_minor: req.shipping_minor, platform_promo_discount_minor: req.platform_promo_discount_minor,
            qty: req.qty, fx_rate_bps: req.fx_rate_bps, partner_share_bps_override: req.partner_share_bps_override, idempotency_key: req.idempotency_key,
        };
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::record_order_platform_fee(env.billing(), &env.event_sink, &plat.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn reverse_fee_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<ReverseOrderFeeInput>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::reverse_order_fee_on_refund(env.billing(), &env.event_sink, &plat.ctx, req, env.now_ms()).await?, &[])
    })).await
}

async fn record_payout_outcome_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<RecordPayoutOutcomeInput>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::record_payout_outcome(env.billing(), &env.event_sink, &plat.ctx, req, env.now_ms()).await?, PB_REDACT)
    })).await
}

async fn issue_credit_note_h(State(s): State<AppState>, plat: PlatformAdminCtx, Json(req): Json<IssueCreditNoteInput>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::issue_credit_note(env.billing(), &env.event_sink, &plat.ctx, req, env.now_ms()).await?, &[])
    })).await
}

async fn revenue_snapshot_h(State(s): State<AppState>, plat: PlatformAdminCtx, body: Option<Json<SnapshotReq>>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let cur = body.map(|b| b.0.currency_code).unwrap_or(CurrencyCode::INR);
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::capture_daily_revenue_snapshot(env.billing(), &env.event_sink, &plat.ctx, cur, env.now_ms()).await?, &[])
    })).await
}

async fn get_wallet_h(State(s): State<AppState>, plat: PlatformAdminCtx, Path(shop_id): Path<String>) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let sid = ShopId::parse(&shop_id)?;
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::get_wallet(env.billing(), &plat.ctx, &sid).await?, &[])
    })).await
}

async fn billing_sweep_h(State(s): State<AppState>, plat: PlatformAdminCtx) -> Response {
    exec_json(&s, plat.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&plat.ctx, &PlatformBillingService::run_billing_sweep(env.billing(), Some(env.store()), None, &env.event_sink, &plat.ctx, env.now_ms()).await?, &[])
    })).await
}
