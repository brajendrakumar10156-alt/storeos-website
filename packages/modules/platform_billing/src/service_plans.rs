//! 100% dynamic versioned plan catalog, optional preset seeding & coupons.

use crate::inputs::{CreatePlatformCouponInput, CreatePlatformPlanInput, UpdatePlatformPlanInput};
use crate::models::{PlatformFeeMode, PlatformPlanCouponDto, PlatformPlanDto};
use crate::repository::PlatformBillingRepository;
use crate::repository_coupons::PlatformCouponRepository;
use crate::service_helpers::{
    commit_pb_named_mutation, empty_meta, guard_operator_read, guard_operator_write,
    make_audit_event,
};
use crate::validators::{validate_coupon_input, validate_plan_input, validate_resource_key};
use serde_json::json;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, EngineError, PaginatedResponse, Paise, PlatformCouponId, PlatformPlanId,
    RequestContext,
};
use storeos_mod_common::{
    clean_metadata_map, require_non_empty, AnchorDayPolicy, BillingInterval,
};

fn build_plan_dto_from_input(
    input: CreatePlatformPlanInput,
    plan_key: String,
    plan_version: i64,
    now_ms: i64,
) -> Result<PlatformPlanDto, EngineError> {
    let display_name = require_non_empty(&input.display_name, "INVALID_PLAN_NAME", "Display name", 120)?;
    let tiers_json = serde_json::to_string(&input.platform_fee_tiers)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let (metadata, _) = clean_metadata_map(Some(input.metadata))?;
    let mut prices = BTreeMap::new();
    for (k, v) in input.prices {
        prices.insert(k.trim().to_ascii_uppercase(), v);
    }
    let mut custom_quotas = BTreeMap::new();
    for (k, v) in input.custom_quotas {
        let ck = validate_resource_key(&k, "INVALID_CUSTOM_QUOTA_KEY")?;
        custom_quotas.insert(ck, v);
    }
    let mut overage_rates = BTreeMap::new();
    for (k, v) in input.overage_rates {
        let ok = validate_resource_key(&k, "INVALID_OVERAGE_KEY")?;
        overage_rates.insert(ok, v);
    }
    Ok(PlatformPlanDto {
        id: PlatformPlanId::new(),
        plan_key,
        plan_version,
        display_name,
        description: input.description.map(|d| d.trim().to_string()).filter(|d| !d.is_empty()),
        sort_order: input.sort_order.unwrap_or(0),
        is_active: input.is_active.unwrap_or(true),
        is_public: input.is_public.unwrap_or(true),
        is_legacy_only: input.is_legacy_only.unwrap_or(false),
        billing_interval: input.billing_interval,
        interval_count: input.interval_count,
        follow_calendar_months: input.follow_calendar_months,
        anchor_day_policy: input.anchor_day_policy.unwrap_or(AnchorDayPolicy::SubscriptionStart),
        custom_anchor_day: input.custom_anchor_day,
        trial_days: input.trial_days.unwrap_or(0),
        trial_requires_mandate: input.trial_requires_mandate,
        intro_price_minor: input.intro_price_minor,
        intro_cycles: input.intro_cycles.unwrap_or(0),
        grace_period_days: input.grace_period_days,
        max_dunning_attempts: input.max_dunning_attempts,
        require_rbi_pre_debit: input.require_rbi_pre_debit,
        pre_debit_lead_hours: input.pre_debit_lead_hours,
        auto_debit_afa_limit_minor: input.auto_debit_afa_limit_minor,
        default_currency: input.default_currency,
        price_minor: input.price_minor,
        prices,
        sac_code: input.sac_code.unwrap_or_else(|| "998314".to_string()),
        gst_rate_bps: input.gst_rate_bps.unwrap_or(1_800),
        tax_inclusive: input.tax_inclusive.unwrap_or(false),
        platform_fee_mode: input.platform_fee_mode.unwrap_or(PlatformFeeMode::None),
        platform_fee_bps: input.platform_fee_bps.unwrap_or(0),
        platform_fee_flat_minor: input.platform_fee_flat_minor.unwrap_or(Paise::ZERO),
        platform_fee_min_minor: input.platform_fee_min_minor,
        platform_fee_max_minor: input.platform_fee_max_minor,
        platform_fee_tiers_json: tiers_json,
        max_staff: input.max_staff.unwrap_or(-1),
        max_products: input.max_products.unwrap_or(-1),
        max_locations: input.max_locations.unwrap_or(-1),
        max_custom_domains: input.max_custom_domains.unwrap_or(0),
        max_webhooks: input.max_webhooks.unwrap_or(0),
        b2_storage_quota_bytes: input.b2_storage_quota_bytes.unwrap_or(-1),
        max_single_video_bytes: input.max_single_video_bytes.unwrap_or(-1),
        d1_storage_quota_bytes: input.d1_storage_quota_bytes.unwrap_or(-1),
        d1_monthly_writes_limit: input.d1_monthly_writes_limit.unwrap_or(-1),
        ai_monthly_builds_limit: input.ai_monthly_builds_limit.unwrap_or(-1),
        ai_monthly_tokens_limit: input.ai_monthly_tokens_limit.unwrap_or(-1),
        api_rpm_limit: input.api_rpm_limit.unwrap_or(-1),
        api_monthly_requests_limit: input.api_monthly_requests_limit.unwrap_or(-1),
        emails_monthly_limit: input.emails_monthly_limit.unwrap_or(-1),
        feature_flags: input.feature_flags,
        custom_quotas,
        overage_rates,
        metadata,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    })
}

pub async fn create_plan(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreatePlatformPlanInput,
    now_ms: i64,
) -> Result<PlatformPlanDto, EngineError> {
    guard_operator_write(ctx, "platform_plan", "create")?;
    let plan_key = validate_plan_input(&input)?;
    let next_ver = PlatformBillingRepository::find_latest_plan_by_key(store, &plan_key)
        .await?
        .map_or(1, |p| p.plan_version + 1);
    let dto = build_plan_dto_from_input(input, plan_key, next_ver, now_ms)?;
    let stmt = PlatformBillingRepository::insert_plan_stmt(&dto)?;
    let audit = make_audit_event(
        ctx,
        &ctx.shop_id,
        "platform_plan.created",
        format!("Created plan '{}' v{}", dto.plan_key, dto.plan_version),
        json!({ "plan_id": dto.id, "plan_key": dto.plan_key, "plan_version": dto.plan_version }),
        now_ms,
    );
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        (
            "platform_billing.plan_created",
            json!({ "plan_id": dto.id, "plan_key": dto.plan_key, "plan_version": dto.plan_version }),
        ),
        now_ms,
    )
    .await?;
    Ok(dto)
}

pub async fn update_plan(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpdatePlatformPlanInput,
    now_ms: i64,
) -> Result<PlatformPlanDto, EngineError> {
    guard_operator_write(ctx, "platform_plan", "update")?;
    let key = validate_resource_key(&input.plan_key, "INVALID_PLAN_KEY")?;
    let mut plan = PlatformBillingRepository::find_latest_plan_by_key(store, &key)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_plan".to_string(),
            id: key.clone(),
        })?;
    let expected_ver = plan.version;

    if let Some(name) = input.display_name {
        plan.display_name = require_non_empty(&name, "INVALID_PLAN_NAME", "Display name", 120)?;
    }
    if let Some(d_opt) = input.description { plan.description = d_opt; }
    if let Some(s) = input.sort_order { plan.sort_order = s; }
    if let Some(v) = input.is_active { plan.is_active = v; }
    if let Some(v) = input.is_public { plan.is_public = v; }
    if let Some(v) = input.is_legacy_only { plan.is_legacy_only = v; }
    if let Some(p) = input.price_minor {
        p.validate_d1_safe()?;
        if p.0 < 0 { return Err(EngineError::Validation { code: "INVALID_PLAN_PRICE", message: "price >= 0".into() }); }
        plan.price_minor = p;
    }
    if let Some(prices) = input.prices { plan.prices = prices; }
    if let Some(v) = input.max_staff { plan.max_staff = v; }
    if let Some(v) = input.max_products { plan.max_products = v; }
    if let Some(v) = input.max_custom_domains { plan.max_custom_domains = v; }
    if let Some(v) = input.ai_monthly_builds_limit { plan.ai_monthly_builds_limit = v; }
    if let Some(v) = input.ai_monthly_tokens_limit { plan.ai_monthly_tokens_limit = v; }
    if let Some(q) = input.custom_quotas { plan.custom_quotas = q; }
    if let Some(f) = input.feature_flags { plan.feature_flags = f; }
    if let Some(o) = input.overage_rates { plan.overage_rates = o; }
    if let Some(bps) = input.platform_fee_bps {
        if bps > 10_000 { return Err(EngineError::Validation { code: "INVALID_FEE_BPS", message: "fee_bps <= 10000".into() }); }
        plan.platform_fee_bps = bps;
    }

    if input.bump_version {
        plan.id = PlatformPlanId::new();
        plan.plan_version = plan.plan_version.checked_add(1).ok_or(EngineError::MathOverflow)?;
        plan.version = 1;
        plan.created_at_ms = now_ms;
        plan.updated_at_ms = now_ms;
        let stmt = PlatformBillingRepository::insert_plan_stmt(&plan)?;
        commit_pb_named_mutation(
            store, sink, ctx, vec![stmt], None, ("platform_billing.plan_version_bumped",
            json!({ "plan_key": plan.plan_key, "plan_version": plan.plan_version })), now_ms,
        ).await?;
        Ok(plan)
    } else {
        plan.updated_at_ms = now_ms;
        let stmt = PlatformBillingRepository::update_plan_in_place_stmt(&plan, expected_ver)?;
        let res = commit_pb_named_mutation(
            store, sink, ctx, vec![stmt], None, ("platform_billing.plan_updated",
            json!({ "plan_key": plan.plan_key, "plan_version": plan.plan_version })), now_ms,
        ).await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict { message: "Plan version conflict".to_string() });
        }
        PlatformBillingRepository::find_plan_by_id(store, &plan.id)
            .await?
            .ok_or_else(|| EngineError::NotFound { entity: "platform_plan".into(), id: plan.id.to_string() })
    }
}

pub async fn get_plan_version(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    plan_key: &str,
    plan_version: i64,
) -> Result<Option<PlatformPlanDto>, EngineError> {
    guard_operator_read(ctx, "platform_plan")?;
    PlatformBillingRepository::find_plan_by_key_and_version(store, plan_key, plan_version).await
}

pub async fn list_plans(
    store: &dyn SqlStore,
    public_only: bool,
    active_only: bool,
    currency_filter: Option<CurrencyCode>,
    take: Option<u32>,
    skip: Option<u64>,
) -> Result<PaginatedResponse<PlatformPlanDto>, EngineError> {
    PlatformBillingRepository::list_plans(store, public_only, active_only, currency_filter, take, skip).await
}

/// Optional sample presets (`starter_sample`, `growth_sample`) seeded ONLY if catalog is completely empty.
pub async fn seed_optional_presets_if_empty(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<Vec<PlatformPlanDto>, EngineError> {
    guard_operator_write(ctx, "platform_plan", "create")?;
    let existing = PlatformBillingRepository::list_plans(store, false, false, None, Some(1), Some(0)).await?;
    if !existing.items.is_empty() {
        return Ok(Vec::new());
    }
    let templates = vec![
        ("starter_template", "Starter Template", 49_900_i64, 150_u32, 3_i64, 250_i64),
        ("growth_template", "Growth Template", 99_900_i64, 50_u32, 10_i64, 5_000_i64),
    ];
    let mut created = Vec::with_capacity(templates.len());
    for (idx, (key, name, price, fee_bps, staff, prods)) in templates.into_iter().enumerate() {
        let inp = CreatePlatformPlanInput {
            plan_key: key.into(), display_name: name.into(), description: None,
            sort_order: Some(idx as i64), is_active: Some(true), is_public: Some(true),
            is_legacy_only: Some(false), billing_interval: BillingInterval::Month,
            interval_count: 1, follow_calendar_months: false, anchor_day_policy: None,
            custom_anchor_day: None, trial_days: Some(14), trial_requires_mandate: false,
            intro_price_minor: None, intro_cycles: None, grace_period_days: None,
            max_dunning_attempts: None, require_rbi_pre_debit: None, pre_debit_lead_hours: None,
            auto_debit_afa_limit_minor: None, default_currency: CurrencyCode::INR,
            price_minor: Paise(price), prices: BTreeMap::new(), sac_code: Some("998314".into()),
            gst_rate_bps: Some(1800), tax_inclusive: Some(false),
            platform_fee_mode: Some(PlatformFeeMode::PercentBps), platform_fee_bps: Some(fee_bps),
            platform_fee_flat_minor: None, platform_fee_min_minor: None, platform_fee_max_minor: None,
            platform_fee_tiers: Vec::new(), max_staff: Some(staff), max_products: Some(prods),
            max_locations: Some(2), max_custom_domains: Some(1), max_webhooks: Some(5),
            b2_storage_quota_bytes: None, max_single_video_bytes: None, d1_storage_quota_bytes: None,
            d1_monthly_writes_limit: None, ai_monthly_builds_limit: Some(20),
            ai_monthly_tokens_limit: None, api_rpm_limit: Some(120),
            api_monthly_requests_limit: None, emails_monthly_limit: None,
            feature_flags: BTreeMap::new(), custom_quotas: BTreeMap::new(),
            overage_rates: BTreeMap::new(), metadata: empty_meta(),
        };
        created.push(create_plan(store, sink, ctx, inp, now_ms).await?);
    }
    Ok(created)
}

pub async fn create_coupon(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreatePlatformCouponInput,
    now_ms: i64,
) -> Result<PlatformPlanCouponDto, EngineError> {
    guard_operator_write(ctx, "platform_coupon", "create")?;
    let code = validate_coupon_input(&input)?;
    let dto = PlatformPlanCouponDto {
        id: PlatformCouponId::new(),
        code,
        discount_kind: input.discount_kind,
        value: input.value,
        currency_code: input.currency_code,
        max_discount_minor: input.max_discount_minor,
        duration_cycles: input.duration_cycles,
        stack_with_intro: input.stack_with_intro,
        max_redemptions: input.max_redemptions,
        redeemed_count: 0,
        eligible_plan_keys: input
            .eligible_plan_keys
            .into_iter()
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect(),
        partner_id: input.partner_id,
        valid_from_ms: input.valid_from_ms,
        valid_until_ms: input.valid_until_ms,
        is_active: true,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let stmt = PlatformCouponRepository::insert_coupon_stmt(&dto)?;
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        None,
        (
            "platform_billing.coupon_created",
            json!({ "coupon_id": dto.id, "code": dto.code }),
        ),
        now_ms,
    )
    .await?;
    Ok(dto)
}
