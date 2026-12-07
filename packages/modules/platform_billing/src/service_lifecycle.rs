//! Tenant subscription onboarding (`start_tenant_subscription`).

use crate::inputs::StartTenantSubscriptionInput;
use crate::models::{
    PlatformCryptoKeys, PlatformGstTreatment, PlatformMandateStatus, TenantPlatformSubscriptionDto,
};
use crate::models_ops::StartTenantSubscriptionOutcome;
use crate::repository::PlatformBillingRepository;
use crate::repository_coupons::PlatformCouponRepository;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_mandates::PlatformMandateRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{
    commit_pb_statements, compute_coupon_discount_minor, compute_domain_binding_hash,
    guard_tenant_self_serve, make_audit_event, resolve_plan_price_for_currency,
};
use crate::service_lifecycle_init::{
    build_initial_artifacts, compute_pre_debit_at_ms, resolve_plan_for_sub,
    sync_store_subscription_state, BuildInitialCtx,
};
use crate::validators::validate_tax_party_fields;
use chrono::{Datelike, FixedOffset, TimeZone};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{
    Actor, EngineError, Paise, PlatformSubscriptionId, RequestContext,
};
use storeos_mod_common::billing_math::{ms_to_local_dt, validate_tz_offset, DAY_MS};
use storeos_mod_common::{clean_metadata_map, resolve_initial_billing_cycle};

pub async fn start_tenant_subscription(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &PlatformCryptoKeys,
    input: StartTenantSubscriptionInput,
    now_ms: i64,
) -> Result<StartTenantSubscriptionOutcome, EngineError> {
    guard_tenant_self_serve(ctx, &input.shop_id, "platform_subscription", "create")?;
    let is_admin = matches!(ctx.actor, Actor::PlatformAdmin { .. });

    if let Some(existing_cycle) = PlatformCycleRepository::find_cycle_by_idempotency(
        store,
        &input.shop_id,
        &input.idempotency_key,
    )
    .await?
        && let Some(sub) =
            PlatformSubscriptionRepository::find_subscription_by_shop(store, &input.shop_id)
                .await?
    {
        let inv =
            PlatformCycleRepository::find_invoice_by_cycle(store, &input.shop_id, &existing_cycle.id)
                .await?;
        return Ok(StartTenantSubscriptionOutcome {
            subscription: sub,
            initial_cycle: Some(existing_cycle),
            initial_invoice: inv,
            portal_client_secret: None,
        });
    }

    if PlatformSubscriptionRepository::find_subscription_by_shop(store, &input.shop_id)
        .await?
        .is_some()
    {
        return Err(EngineError::Conflict {
            message: "Tenant already owns a platform subscription; switch plans instead".to_string(),
        });
    }

    if input.verify_store_exists
        && let Some(sdb) = store_db
    {
        let exists = sdb
            .query_one_opt(
                "SELECT id FROM stores WHERE id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&input.shop_id).into()],
            )
            .await?;
        if exists.is_none() {
            return Err(EngineError::NotFound {
                entity: "store".to_string(),
                id: input.shop_id.to_string(),
            });
        }
    }

    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;
    if !is_admin && !ctrl.self_signup_enabled {
        return Err(EngineError::Forbidden {
            resource: "platform_subscription".to_string(),
            operation: "self_signup_disabled".to_string(),
        });
    }
    if !is_admin && ctrl.maintenance_mode {
        return Err(EngineError::Transient(
            "Platform billing is temporarily in maintenance mode".to_string(),
        ));
    }
    if !is_admin && input.override_contracted_price_minor.is_some() {
        return Err(EngineError::Forbidden {
            resource: "platform_subscription".to_string(),
            operation: "price_override_requires_admin".to_string(),
        });
    }
    let b2b_terms = input.b2b_net_terms_days.unwrap_or(0);
    if !is_admin && b2b_terms > 0 {
        return Err(EngineError::Forbidden {
            resource: "platform_subscription".to_string(),
            operation: "b2b_net_terms_require_admin".to_string(),
        });
    }

    let plan = resolve_plan_for_sub(store, &input.plan_key, input.plan_version).await?;
    if !plan.is_active || (!is_admin && (!plan.is_public || plan.is_legacy_only)) {
        return Err(EngineError::Forbidden {
            resource: "platform_plan".to_string(),
            operation: "plan_unavailable".to_string(),
        });
    }

    let currency = input.currency_code.unwrap_or(plan.default_currency);
    let (catalog_price, catalog_intro) = resolve_plan_price_for_currency(&plan, currency);
    let contracted_price = input.override_contracted_price_minor.unwrap_or(catalog_price);
    contracted_price.validate_d1_safe()?;

    let eff_trial_days = if ctrl.allow_new_free_trials { plan.trial_days } else { 0 };
    if eff_trial_days > 0 && plan.trial_requires_mandate && input.mandate_id.is_none() {
        return Err(EngineError::Validation {
            code: "TRIAL_MANDATE_REQUIRED",
            message: "This trial plan requires an active auto-debit mandate".to_string(),
        });
    }
    if let Some(ref mid) = input.mandate_id {
        let m = PlatformMandateRepository::find_mandate_by_id(store, &input.shop_id, mid)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "platform_mandate".to_string(),
                id: mid.to_string(),
            })?;
        if m.status != PlatformMandateStatus::Active || m.currency_code != currency {
            return Err(EngineError::Validation {
                code: "INVALID_MANDATE_FOR_SUBSCRIPTION",
                message: "Mandate must be ACTIVE and match subscription currency".to_string(),
            });
        }
    }

    let (buyer_country, buyer_state, buyer_gstin) = validate_tax_party_fields(
        input.buyer_country_code.as_deref().unwrap_or("IN"),
        input.buyer_state_code.as_deref(),
        input.buyer_gstin.as_deref(),
    )?;
    let gst_treatment = input.gst_treatment.unwrap_or_else(|| {
        if buyer_country != "IN" {
            PlatformGstTreatment::OverseasExport
        } else if buyer_gstin.is_some() {
            PlatformGstTreatment::Regular
        } else {
            PlatformGstTreatment::Unregistered
        }
    });

    let tz_offset_secs = input.timezone_offset_secs.unwrap_or(19_800);
    validate_tz_offset(tz_offset_secs)?;
    let tz_name = input.timezone.unwrap_or_else(|| "Asia/Kolkata".to_string());
    let follow_cal = input.follow_calendar_months.unwrap_or(plan.follow_calendar_months);
    let anchor_policy = input.anchor_day_policy.unwrap_or(plan.anchor_day_policy);
    let custom_day = input.custom_anchor_day.or(plan.custom_anchor_day);

    let (trial_starts, trial_ends, period_start, period_end, next_billing, anchor_day) =
        if eff_trial_days > 0 {
            let t_end = now_ms
                .checked_add(
                    i64::from(eff_trial_days)
                        .checked_mul(DAY_MS)
                        .ok_or(EngineError::MathOverflow)?,
                )
                .ok_or(EngineError::MathOverflow)?;
            let (ad, _, _) = resolve_initial_billing_cycle(
                anchor_policy, custom_day, t_end, tz_offset_secs, plan.billing_interval,
                plan.interval_count, follow_cal,
            )?;
            (Some(now_ms), Some(t_end), now_ms, t_end, t_end, ad)
        } else {
            let (ad, ps, pe) = resolve_initial_billing_cycle(
                anchor_policy, custom_day, now_ms, tz_offset_secs, plan.billing_interval,
                plan.interval_count, follow_cal,
            )?;
            (None, None, ps, pe, pe, ad)
        };
    let anchor_month = FixedOffset::east_opt(tz_offset_secs)
        .and_then(|tz| tz.timestamp_millis_opt(period_start).single())
        .map_or_else(
            || ms_to_local_dt(period_start, 0).map_or(1, |d| d.month() as u8),
            |dt| dt.month() as u8,
        );

    let using_intro = eff_trial_days == 0
        && catalog_intro.is_some()
        && plan.intro_cycles > 0
        && input.override_contracted_price_minor.is_none();
    let gross_cycle_base = if using_intro {
        catalog_intro.unwrap_or(contracted_price)
    } else {
        contracted_price
    };

    let mut coupon_opt = None;
    let mut discount_minor = Paise::ZERO;
    if let Some(ref code) = input.coupon_code {
        let cp = PlatformCouponRepository::find_coupon_by_code(store, code)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "platform_plan_coupon".to_string(),
                id: code.clone(),
            })?;
        discount_minor = compute_coupon_discount_minor(
            &cp, gross_cycle_base, currency, &plan.plan_key, using_intro, now_ms,
        )?;
        coupon_opt = Some(cp);
    }

    let sub_id = PlatformSubscriptionId::new();
    let (metadata, _) = clean_metadata_map(Some(input.metadata))?;
    let mut art = build_initial_artifacts(BuildInitialCtx {
        store,
        keys,
        ctrl: &ctrl,
        shop_id: &input.shop_id,
        sub_id: &sub_id,
        plan: &plan,
        currency,
        gst_treatment,
        buyer_country: &buyer_country,
        buyer_state: &buyer_state,
        buyer_gstin: buyer_gstin.as_deref(),
        eff_trial_days,
        b2b_terms,
        gross_cycle_base,
        discount_minor,
        period_start,
        period_end,
        idempotency_key: &input.idempotency_key,
        now_ms,
    })
    .await?;

    let mut stmts = Vec::with_capacity(5);
    if let Some(ref cp) = coupon_opt {
        stmts.push(PlatformCouponRepository::increment_coupon_redemption_stmt(
            &cp.id, cp.version, now_ms,
        ));
    }
    let rem_intro = if using_intro {
        plan.intro_cycles.saturating_sub(1)
    } else if eff_trial_days > 0 {
        plan.intro_cycles
    } else {
        0
    };
    let rem_coupon = coupon_opt.as_ref().and_then(|c| c.duration_cycles).unwrap_or(0);
    let pre_debit_at = compute_pre_debit_at_ms(&ctrl, &plan, next_billing);
    let domain_hash = input
        .domain_binding_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|h| compute_domain_binding_hash(&keys.hmac_index_key, h))
        .transpose()?;

    let sub = TenantPlatformSubscriptionDto {
        id: sub_id,
        shop_id: input.shop_id.clone(),
        plan_id: plan.id.clone(),
        plan_key: plan.plan_key.clone(),
        plan_version: plan.plan_version,
        mandate_id: input.mandate_id,
        coupon_id: coupon_opt.as_ref().map(|c| c.id.clone()),
        remaining_coupon_cycles: rem_coupon,
        remaining_intro_cycles: rem_intro,
        state: art.sub_state,
        is_grandfathered: input.is_grandfathered.unwrap_or(true),
        plan_snapshot: plan.clone(),
        timezone: tz_name,
        timezone_offset_secs: tz_offset_secs,
        anchor_day,
        anchor_month,
        billing_interval: plan.billing_interval,
        interval_count: plan.interval_count,
        follow_calendar_months: follow_cal,
        currency_code: currency,
        contracted_price_minor: contracted_price,
        credit_balance_minor: Paise::ZERO,
        receivable_balance_minor: Paise::ZERO,
        gst_treatment,
        buyer_country_code: buyer_country,
        buyer_state_code: buyer_state,
        buyer_gstin,
        tax_inclusive: plan.tax_inclusive,
        b2b_net_terms_days: b2b_terms,
        started_at_ms: now_ms,
        trial_starts_at_ms: trial_starts,
        trial_ends_at_ms: trial_ends,
        current_period_start_ms: period_start,
        current_period_end_ms: period_end,
        next_billing_at_ms: next_billing,
        pre_debit_notify_at_ms: pre_debit_at,
        grace_ends_at_ms: None,
        halted_at_ms: None,
        halt_reason: None,
        dunning_attempt: 0,
        max_dunning_attempts: plan.max_dunning_attempts.unwrap_or(ctrl.default_dunning_max_attempts),
        next_retry_at_ms: None,
        cancel_at_period_end: false,
        canceled_at_ms: None,
        cancel_reason: None,
        last_error_code: None,
        last_error_message: None,
        metadata,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    stmts.push(PlatformSubscriptionRepository::insert_subscription_stmt(
        &sub,
        art.secret_hmac.as_deref(),
        art.secret_exp,
        domain_hash.as_deref(),
    )?);
    stmts.append(&mut art.stmts);

    let audit = make_audit_event(
        ctx,
        &sub.shop_id,
        "platform_subscription.created",
        format!("Started plan '{}' v{}", sub.plan_key, sub.plan_version),
        json!({ "subscription_id": sub.id, "state": sub.state.as_str() }),
        now_ms,
    );
    commit_pb_statements(
        store,
        sink,
        ctx,
        stmts,
        Some(audit),
        PlatformBillingEvent::SubscriptionCreated {
            subscription_id: sub.id.clone(),
            plan_key: sub.plan_key.clone(),
        },
        now_ms,
    )
    .await?;

    sync_store_subscription_state(store_db, sink, ctx, &sub.shop_id, sub.state, now_ms).await?;

    Ok(StartTenantSubscriptionOutcome {
        subscription: sub,
        initial_cycle: art.cycle,
        initial_invoice: art.invoice,
        portal_client_secret: art.plain_secret,
    })
}
