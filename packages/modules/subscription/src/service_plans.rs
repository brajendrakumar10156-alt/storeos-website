//! Plan CRUD for `storeos-subscription` (`service_plans.rs`).

use crate::inputs::{CreatePlanInput, SubscriptionPlanFilter, UpdatePlanInput};
use crate::models::{
    InvoiceTiming, PlanKind, SubscriptionPlanDto, SubscriptionPlanItemDto,
    DEFAULT_PRE_DEBIT_LEAD_HOURS, DEFAULT_RBI_AFA_LIMIT_MINOR,
};
use crate::repository::{opt_str_sql, SubscriptionRepository};
use crate::service::{guard_sub_read, guard_sub_write};
use crate::validators::{validate_plan_commercials, validate_rbi_policy_bounds};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PaginatedResponse, Paise, RequestContext, SubscriptionPlanId,
    SubscriptionPlanItemId,
};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, is_storefront_actor, require_non_empty,
    sanitize_slug, AnchorDayPolicy, OutboxMutation,
};
use storeos_tax::validators::validate_gst_hsn_sac;

pub async fn create_plan(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreatePlanInput,
    now_ms: i64,
) -> Result<SubscriptionPlanDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: "subscription".to_string(),
            operation: "create_plan".to_string(),
        });
    }
    guard_sub_write(ctx, "store_subscription_plan", "subscription_plan", "create")?;
    validate_plan_commercials(&input)?;

    let slug = sanitize_slug(&input.slug, "INVALID_PLAN_SLUG", 64)?;
    let name = require_non_empty(&input.name, "INVALID_PLAN_NAME", "name", 160)?;
    let description = input
        .description
        .map(|d| require_non_empty(&d, "INVALID_PLAN_DESCRIPTION", "description", 1024))
        .transpose()?;
    let hsn_class = validate_gst_hsn_sac(input.hsn_sac_code.as_deref().unwrap_or("998314"))?;
    let (metadata, meta_json) = clean_metadata_map(Some(input.metadata))?;

    let plan_id = SubscriptionPlanId::new();
    let plan = SubscriptionPlanDto {
        id: plan_id.clone(),
        shop_id: ctx.shop_id.clone(),
        slug,
        name,
        description,
        plan_kind: input.plan_kind.unwrap_or(PlanKind::Plan),
        is_active: true,
        is_public: input.is_public.unwrap_or(true),
        billing_interval: input.billing_interval,
        interval_count: input.interval_count,
        follow_calendar_months: input.follow_calendar_months,
        anchor_day_policy: input.anchor_day_policy.unwrap_or(AnchorDayPolicy::SubscriptionStart),
        custom_anchor_day: input.custom_anchor_day,
        invoice_timing: input.invoice_timing.unwrap_or(InvoiceTiming::BeginningOfPeriod),
        days_before_start: input.days_before_start.unwrap_or(0),
        is_prepaid: input.is_prepaid.unwrap_or(true),
        currency_code: input.currency_code,
        base_amount_minor: input.base_amount_minor,
        setup_fee_minor: input.setup_fee_minor.unwrap_or(Paise::ZERO),
        trial_days: input.trial_days.unwrap_or(0),
        trial_requires_mandate: input.trial_requires_mandate.unwrap_or(false),
        subscribe_discount_bps: input.subscribe_discount_bps.unwrap_or(0),
        min_cycles: input.min_cycles.unwrap_or(0),
        max_cycles: input.max_cycles,
        primary_product_id: input.primary_product_id,
        primary_variant_id: input.primary_variant_id,
        hsn_sac_code: hsn_class.code.clone(),
        is_service: hsn_class.is_service,
        gst_rate_bps: input.gst_rate_bps.unwrap_or(0),
        tax_inclusive: input.tax_inclusive.unwrap_or(true),
        max_dunning_attempts: input.max_dunning_attempts.unwrap_or(3),
        grace_period_days: input.grace_period_days.unwrap_or(7),
        days_until_due: input.days_until_due.unwrap_or(0),
        cancel_after_grace: input.cancel_after_grace.unwrap_or(true),
        late_fee_bps: input.late_fee_bps.unwrap_or(0),
        require_rbi_pre_debit_notice: input.require_rbi_pre_debit_notice.unwrap_or(true),
        pre_debit_lead_hours: input.pre_debit_lead_hours.unwrap_or(DEFAULT_PRE_DEBIT_LEAD_HOURS),
        auto_debit_afa_limit_minor: input
            .auto_debit_afa_limit_minor
            .unwrap_or(Paise(DEFAULT_RBI_AFA_LIMIT_MINOR)),
        max_late_catchup_cycles: input.max_late_catchup_cycles.unwrap_or(1).clamp(1, 12),
        pause_max_days: input.pause_max_days.unwrap_or(90).clamp(1, 365),
        allow_buyer_pause: input.allow_buyer_pause.unwrap_or(true),
        allow_buyer_skip: input.allow_buyer_skip.unwrap_or(true),
        allow_buyer_plan_switch: input.allow_buyer_plan_switch.unwrap_or(true),
        items: Vec::with_capacity(input.items.len()),
        metadata,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let mut stmts = Vec::with_capacity(1 + input.items.len());
    stmts.push(insert_plan_stmt(&plan, &meta_json));

    let mut plan_out = plan;
    for raw_item in input.items {
        let item_hsn = validate_gst_hsn_sac(raw_item.hsn_sac_code.as_deref().unwrap_or(&plan_out.hsn_sac_code))?;
        let title = require_non_empty(&raw_item.title, "INVALID_ITEM_TITLE", "title", 180)?;
        let item_dto = SubscriptionPlanItemDto {
            id: SubscriptionPlanItemId::new(),
            shop_id: ctx.shop_id.clone(),
            plan_id: plan_id.clone(),
            item_kind: raw_item.item_kind,
            product_id: raw_item.product_id,
            variant_id: raw_item.variant_id,
            title,
            hsn_sac_code: item_hsn.code,
            is_service: item_hsn.is_service,
            unit_amount_minor: raw_item.unit_amount_minor,
            default_qty: raw_item.default_qty,
            is_qty_mutable: raw_item.is_qty_mutable,
            min_qty: raw_item.min_qty,
            max_qty: raw_item.max_qty,
            gst_rate_bps: raw_item.gst_rate_bps,
            sort_order: raw_item.sort_order,
        };
        stmts.push(SubscriptionRepository::insert_plan_item_stmt(&item_dto, now_ms));
        plan_out.items.push(item_dto);
    }
    let mutation = OutboxMutation::named(
        "subscription_plan.created",
        json!({ "shop_id": ctx.shop_id, "plan_id": plan_out.id, "slug": plan_out.slug }),
    );
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    Ok(plan_out)
}

fn insert_plan_stmt(p: &SubscriptionPlanDto, meta_json: &str) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO subscription_plans (
            id, shop_id, slug, name, description, plan_kind, is_active, is_public, billing_interval, interval_count,
            follow_calendar_months, anchor_day_policy, custom_anchor_day, invoice_timing, days_before_start, is_prepaid,
            currency_code, base_amount_minor, setup_fee_minor, trial_days, trial_requires_mandate, subscribe_discount_bps,
            min_cycles, max_cycles, primary_product_id, primary_variant_id, hsn_sac_code, is_service, gst_rate_bps,
            tax_inclusive, max_dunning_attempts, grace_period_days, days_until_due, cancel_after_grace, late_fee_bps,
            require_rbi_pre_debit_notice, pre_debit_lead_hours, auto_debit_afa_limit_minor, max_late_catchup_cycles,
            pause_max_days, allow_buyer_pause, allow_buyer_skip, allow_buyer_plan_switch, metadata_json, version,
            created_at_ms, updated_at_ms, deleted_at_ms
        ) VALUES (
            ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL
        )",
        vec![
            (&p.id).into(), (&p.shop_id).into(), p.slug.as_str().into(), p.name.as_str().into(),
            opt_str_sql(p.description.as_deref()), p.plan_kind.as_str().into(), p.is_active.into(),
            p.is_public.into(), p.billing_interval.as_str().into(), i64::from(p.interval_count).into(),
            p.follow_calendar_months.into(), p.anchor_day_policy.as_str().into(),
            p.custom_anchor_day.map(|v| i64::from(v).into()).unwrap_or(SqlValue::Null),
            p.invoice_timing.as_str().into(), i64::from(p.days_before_start).into(), p.is_prepaid.into(),
            p.currency_code.as_str().into(), p.base_amount_minor.0.into(), p.setup_fee_minor.0.into(),
            i64::from(p.trial_days).into(), p.trial_requires_mandate.into(), i64::from(p.subscribe_discount_bps).into(),
            i64::from(p.min_cycles).into(), p.max_cycles.map(|v| i64::from(v).into()).unwrap_or(SqlValue::Null),
            p.primary_product_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            p.primary_variant_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            p.hsn_sac_code.as_str().into(), p.is_service.into(), i64::from(p.gst_rate_bps).into(),
            p.tax_inclusive.into(), i64::from(p.max_dunning_attempts).into(), i64::from(p.grace_period_days).into(),
            i64::from(p.days_until_due).into(), p.cancel_after_grace.into(), i64::from(p.late_fee_bps).into(),
            p.require_rbi_pre_debit_notice.into(), p.pre_debit_lead_hours.into(), p.auto_debit_afa_limit_minor.0.into(),
            i64::from(p.max_late_catchup_cycles).into(), i64::from(p.pause_max_days).into(),
            p.allow_buyer_pause.into(), p.allow_buyer_skip.into(), p.allow_buyer_plan_switch.into(),
            meta_json.into(), 1_i64.into(), p.created_at_ms.into(), p.updated_at_ms.into(),
        ],
    )
}

pub async fn update_plan(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    plan_id: &SubscriptionPlanId, input: UpdatePlanInput, now_ms: i64,
) -> Result<SubscriptionPlanDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "update_plan".into() });
    }
    guard_sub_write(ctx, "store_subscription_plan", "subscription_plan", "update")?;
    let mut plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: plan_id.to_string() })?;
    if plan.version != input.expected_version {
        return Err(EngineError::Conflict { message: "Plan version mismatch".into() });
    }
    if let Some(n) = input.name {
        plan.name = require_non_empty(&n, "INVALID_PLAN_NAME", "name", 160)?;
    }
    if let Some(desc_opt) = input.description {
        plan.description = desc_opt
            .map(|d| require_non_empty(&d, "INVALID_PLAN_DESCRIPTION", "description", 1024))
            .transpose()?;
    }
    if let Some(a) = input.is_active { plan.is_active = a; }
    if let Some(p) = input.is_public { plan.is_public = p; }
    if let Some(amt) = input.base_amount_minor {
        amt.validate_d1_safe()?;
        if amt.0 < 0 {
            return Err(EngineError::Validation { code: "INVALID_PLAN_AMOUNT", message: "Negative base_amount_minor".into() });
        }
        plan.base_amount_minor = amt;
    }
    if let Some(dbps) = input.subscribe_discount_bps {
        if dbps > 10_000 {
            return Err(EngineError::Validation { code: "INVALID_DISCOUNT_BPS", message: "subscribe_discount_bps <= 10000".into() });
        }
        plan.subscribe_discount_bps = dbps;
    }
    if let Some(md) = input.max_dunning_attempts {
        if !(1..=10).contains(&md) {
            return Err(EngineError::Validation { code: "INVALID_DUNNING_ATTEMPTS", message: "max_dunning_attempts 1..=10".into() });
        }
        plan.max_dunning_attempts = md;
    }
    if let Some(gp) = input.grace_period_days { plan.grace_period_days = gp.min(60); }
    if let Some(rbi) = input.require_rbi_pre_debit_notice { plan.require_rbi_pre_debit_notice = rbi; }
    if let Some(lh) = input.pre_debit_lead_hours { plan.pre_debit_lead_hours = lh; }
    if let Some(afa) = input.auto_debit_afa_limit_minor { plan.auto_debit_afa_limit_minor = afa; }
    validate_rbi_policy_bounds(plan.require_rbi_pre_debit_notice, plan.pre_debit_lead_hours, plan.auto_debit_afa_limit_minor.0)?;
    if let Some(bp) = input.allow_buyer_pause { plan.allow_buyer_pause = bp; }
    if let Some(bs) = input.allow_buyer_skip { plan.allow_buyer_skip = bs; }
    if let Some(bw) = input.allow_buyer_plan_switch { plan.allow_buyer_plan_switch = bw; }
    if let Some(m) = input.metadata {
        let (clean, _) = clean_metadata_map(Some(m))?;
        plan.metadata = clean;
    }
    let meta_json = SubscriptionRepository::meta_json(&plan.metadata)?;
    let stmt = SqlStmt::new(
        "UPDATE subscription_plans SET name = ?, description = ?, is_active = ?, is_public = ?, base_amount_minor = ?, subscribe_discount_bps = ?, max_dunning_attempts = ?, grace_period_days = ?, require_rbi_pre_debit_notice = ?, pre_debit_lead_hours = ?, auto_debit_afa_limit_minor = ?, allow_buyer_pause = ?, allow_buyer_skip = ?, allow_buyer_plan_switch = ?, metadata_json = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
        vec![
            plan.name.as_str().into(), opt_str_sql(plan.description.as_deref()), plan.is_active.into(),
            plan.is_public.into(), plan.base_amount_minor.0.into(), i64::from(plan.subscribe_discount_bps).into(),
            i64::from(plan.max_dunning_attempts).into(), i64::from(plan.grace_period_days).into(),
            plan.require_rbi_pre_debit_notice.into(), plan.pre_debit_lead_hours.into(),
            plan.auto_debit_afa_limit_minor.0.into(), plan.allow_buyer_pause.into(), plan.allow_buyer_skip.into(),
            plan.allow_buyer_plan_switch.into(), meta_json.into(), now_ms.into(),
            (&plan.id).into(), (&ctx.shop_id).into(), input.expected_version.into(),
        ],
    );
    let mutation = OutboxMutation::named(
        "subscription_plan.updated",
        json!({ "shop_id": ctx.shop_id, "plan_id": plan.id }),
    );
    let res = commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "Concurrent plan update conflict".into() });
    }
    SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: plan_id.to_string() })
}

pub async fn retrieve_plan(
    store: &dyn SqlStore, ctx: &RequestContext, plan_id: &SubscriptionPlanId,
) -> Result<SubscriptionPlanDto, EngineError> {
    guard_sub_read(ctx, "store_subscription_plan", "subscription_plan", "read")?;
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: plan_id.to_string() })?;
    if is_storefront_actor(&ctx.actor) && (!plan.is_active || !plan.is_public) {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "read_hidden_plan".into() });
    }
    Ok(plan)
}

pub async fn list_plans(
    store: &dyn SqlStore, ctx: &RequestContext, filter: &SubscriptionPlanFilter,
) -> Result<PaginatedResponse<SubscriptionPlanDto>, EngineError> {
    guard_sub_read(ctx, "store_subscription_plan", "subscription_plan", "read")?;
    SubscriptionRepository::list_plans(store, &ctx.shop_id, filter).await
}
