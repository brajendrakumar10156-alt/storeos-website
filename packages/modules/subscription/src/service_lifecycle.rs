//! Subscription creation (`subscribe_customer`) for `storeos-subscription`.

use crate::engine_schedule::resolve_next_billing_window;
use crate::inputs::{SubscribeCustomerInput, SubscriptionItemQtyInput};
use crate::models::{
    CustomerSubscriptionDto, MandateStatus, PlanItemKind, SubscriptionCryptoKeys,
    SubscriptionItemDto, SubscriptionPlanDto,
};
use crate::models_ops::SubscribeOutcome;
use crate::repository::SubscriptionRepository;
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service::{
    build_event_dto, compute_items_subtotal_and_discount, guard_sub_write,
    resolve_seller_tax_context, resolve_store_tz_offset,
};
use crate::service_lifecycle_confirm::insert_subscription_stmt;
use crate::service_lifecycle_init_artifacts::build_initial_artifacts;
use chrono::{Datelike, FixedOffset, TimeZone};
use serde_json::Map;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CustomerId, EngineError, Paise, RequestContext, ShopId, SubscriptionId, SubscriptionItemId,
};
use storeos_mod_common::billing_math::DAY_MS;
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, is_storefront_actor, require_non_empty,
    resolve_initial_billing_cycle, OutboxMutation,
};

fn build_sub_items(
    shop_id: &ShopId, sub_id: &SubscriptionId, plan: &SubscriptionPlanDto, sub_qty: u32,
    overrides: &[SubscriptionItemQtyInput], is_storefront: bool,
) -> Result<Vec<SubscriptionItemDto>, EngineError> {
    if plan.items.is_empty() {
        return Ok(vec![SubscriptionItemDto {
            id: SubscriptionItemId::new(),
            shop_id: shop_id.clone(),
            subscription_id: sub_id.clone(),
            plan_item_id: None,
            item_kind: PlanItemKind::BaseItem,
            product_id: plan.primary_product_id.clone(),
            variant_id: plan.primary_variant_id.clone(),
            title: plan.name.clone(),
            hsn_sac_code: plan.hsn_sac_code.clone(),
            is_service: plan.is_service,
            qty: sub_qty,
            unit_amount_minor: plan.base_amount_minor,
            gst_rate_bps: plan.gst_rate_bps,
            is_active: true,
        }]);
    }
    if overrides.is_empty() {
        return plan
            .items
            .iter()
            .map(|pi| {
                let qty = if pi.item_kind == PlanItemKind::BaseItem {
                    pi.default_qty.checked_mul(sub_qty).ok_or(EngineError::MathOverflow)?
                } else {
                    pi.default_qty
                };
                if qty < pi.min_qty || qty > pi.max_qty {
                    return Err(EngineError::Validation {
                        code: "INVALID_ITEM_QTY",
                        message: format!("Quantity {qty} outside bounds {}..={}", pi.min_qty, pi.max_qty),
                    });
                }
                Ok(SubscriptionItemDto {
                    id: SubscriptionItemId::new(),
                    shop_id: shop_id.clone(),
                    subscription_id: sub_id.clone(),
                    plan_item_id: Some(pi.id.clone()),
                    item_kind: pi.item_kind,
                    product_id: pi.product_id.clone(),
                    variant_id: pi.variant_id.clone(),
                    title: pi.title.clone(),
                    hsn_sac_code: pi.hsn_sac_code.clone(),
                    is_service: pi.is_service,
                    qty,
                    unit_amount_minor: pi.unit_amount_minor,
                    gst_rate_bps: pi.gst_rate_bps,
                    is_active: true,
                })
            })
            .collect();
    }
    let mut out = Vec::with_capacity(overrides.len());
    for ov in overrides {
        let Some(ref pi_id) = ov.plan_item_id else {
            return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "unlisted_item".into() });
        };
        let pi = plan.items.iter().find(|p| &p.id == pi_id).ok_or_else(|| {
            EngineError::Validation { code: "UNKNOWN_PLAN_ITEM", message: "Unknown plan_item_id".into() }
        })?;
        if is_storefront && (ov.unit_amount_minor.is_some() || ov.gst_rate_bps.is_some()) {
            return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "price_override_denied".into() });
        }
        if !pi.is_qty_mutable && ov.qty != pi.default_qty {
            return Err(EngineError::Validation { code: "IMMUTABLE_ITEM_QTY", message: "Quantity is locked".into() });
        }
        if ov.qty < pi.min_qty || ov.qty > pi.max_qty {
            return Err(EngineError::Validation { code: "INVALID_ITEM_QTY", message: "Quantity out of bounds".into() });
        }
        out.push(SubscriptionItemDto {
            id: SubscriptionItemId::new(),
            shop_id: shop_id.clone(),
            subscription_id: sub_id.clone(),
            plan_item_id: Some(pi.id.clone()),
            item_kind: pi.item_kind,
            product_id: pi.product_id.clone(),
            variant_id: pi.variant_id.clone(),
            title: pi.title.clone(),
            hsn_sac_code: pi.hsn_sac_code.clone(),
            is_service: pi.is_service,
            qty: ov.qty,
            unit_amount_minor: ov.unit_amount_minor.unwrap_or(pi.unit_amount_minor),
            gst_rate_bps: ov.gst_rate_bps.unwrap_or(pi.gst_rate_bps),
            is_active: true,
        });
    }
    Ok(out)
}

pub async fn subscribe_customer(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    keys: &SubscriptionCryptoKeys, input: SubscribeCustomerInput,
    invoice_prefix: &str, now_ms: i64,
) -> Result<SubscribeOutcome, EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "create")?;
    let is_storefront = is_storefront_actor(&ctx.actor);
    let customer_id: CustomerId = if is_storefront {
        let auth_cid = ctx.actor.customer_id().ok_or_else(|| EngineError::Forbidden {
            resource: "subscription".into(),
            operation: "authenticated_customer_required".into(),
        })?;
        if input.customer_id.as_ref().is_some_and(|cid| cid != auth_cid) {
            return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "customer_idor".into() });
        }
        auth_cid.clone()
    } else {
        input.customer_id.clone().ok_or_else(|| EngineError::Validation {
            code: "CUSTOMER_ID_REQUIRED",
            message: "customer_id required".into(),
        })?
    };
    if input.qty == 0 || input.qty > 1000 {
        return Err(EngineError::Validation { code: "INVALID_SUB_QTY", message: "qty must be 1..=1000".into() });
    }
    let (store_tz, _) =
        SubscriptionRepository::verify_store_and_customer_active(store, &ctx.shop_id, &customer_id).await?;
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &input.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: input.plan_id.to_string() })?;
    if !plan.is_active || (is_storefront && !plan.is_public) {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "plan_unavailable".into() });
    }
    if plan.trial_days > 0 && plan.trial_requires_mandate && input.mandate_id.is_none() {
        return Err(EngineError::Validation { code: "TRIAL_MANDATE_REQUIRED", message: "Trial requires active mandate".into() });
    }
    if let Some(ref mid) = input.mandate_id {
        let m = SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mid)
            .await?
            .ok_or_else(|| EngineError::NotFound { entity: "subscription_mandate".into(), id: mid.to_string() })?;
        if m.customer_id != customer_id || m.currency_code != plan.currency_code || m.status != MandateStatus::Active {
            return Err(EngineError::Validation { code: "INVALID_MANDATE_FOR_SUBSCRIPTION", message: "Invalid mandate".into() });
        }
    }

    let sub_id = SubscriptionId::new();
    let items = build_sub_items(&ctx.shop_id, &sub_id, &plan, input.qty, &input.items, is_storefront)?;
    let (recurring_subtotal, discount_minor) = compute_items_subtotal_and_discount(&items, plan.subscribe_discount_bps)?;
    let (timezone, tz_offset_secs) =
        resolve_store_tz_offset(&store_tz, input.timezone_override, input.timezone_offset_secs_override)?;
    let tax_ctx = resolve_seller_tax_context(
        store, &ctx.shop_id, input.seller_state_code.as_deref(), input.buyer_state_code.as_deref(),
        input.buyer_gstin.as_deref(),
    )
    .await?;
    let (metadata, meta_json) = clean_metadata_map(Some(input.metadata))?;
    let merchant_ref = input
        .merchant_reference_id
        .map(|s| require_non_empty(&s, "INVALID_MERCHANT_REF", "merchant_reference_id", 128))
        .transpose()?;

    let (trial_starts, trial_ends, period_start, period_end, next_billing, anchor_day) =
        if plan.trial_days > 0 {
            let t_end = now_ms
                .checked_add(i64::from(plan.trial_days).checked_mul(DAY_MS).ok_or(EngineError::MathOverflow)?)
                .ok_or(EngineError::MathOverflow)?;
            let (ad, _, _) = resolve_initial_billing_cycle(
                plan.anchor_day_policy, plan.custom_anchor_day, t_end, tz_offset_secs,
                plan.billing_interval, plan.interval_count, plan.follow_calendar_months,
            )?;
            (Some(now_ms), Some(t_end), now_ms, t_end, t_end, ad)
        } else {
            let (ad, ps, pe) = resolve_initial_billing_cycle(
                plan.anchor_day_policy, plan.custom_anchor_day, now_ms, tz_offset_secs,
                plan.billing_interval, plan.interval_count, plan.follow_calendar_months,
            )?;
            (None, None, ps, pe, pe, ad)
        };
    let anchor_month: u8 = FixedOffset::east_opt(tz_offset_secs)
        .and_then(|tz| tz.timestamp_millis_opt(period_start).single())
        .and_then(|dt| u8::try_from(dt.month()).ok())
        .unwrap_or(1);
    let (_, _, next_pre_debit) = resolve_next_billing_window(
        anchor_day, next_billing, tz_offset_secs, plan.billing_interval, plan.interval_count,
        plan.follow_calendar_months, plan.require_rbi_pre_debit_notice, plan.pre_debit_lead_hours,
    )?;

    let art = build_initial_artifacts(
        store, ctx, keys, &sub_id, &plan, &items, &tax_ctx, input.initial_payment_id,
        input.provider_payment_ref, invoice_prefix, tz_offset_secs, period_start, period_end, now_ms,
    )
    .await?;

    let sub = CustomerSubscriptionDto {
        id: sub_id.clone(),
        shop_id: ctx.shop_id.clone(),
        customer_id: customer_id.clone(),
        plan_id: plan.id.clone(),
        mandate_id: input.mandate_id,
        merchant_reference_id: merchant_ref,
        status: art.sub_status,
        timezone,
        timezone_offset_secs: tz_offset_secs,
        anchor_day,
        anchor_month,
        started_at_ms: now_ms,
        trial_starts_at_ms: trial_starts,
        trial_ends_at_ms: trial_ends,
        current_period_start_ms: period_start,
        current_period_end_ms: period_end,
        next_billing_at_ms: next_billing,
        pre_debit_notify_at_ms: next_pre_debit,
        last_billed_at_ms: art.last_billed_at_ms,
        pause_scheduled_at_ms: None,
        paused_at_ms: None,
        pause_expires_at_ms: None,
        cancel_at_period_end: false,
        cancel_scheduled_at_ms: None,
        canceled_at_ms: None,
        cancel_reason: None,
        completed_cycles: art.completed_cycles,
        skipped_cycles: 0,
        currency_code: plan.currency_code,
        recurring_subtotal_minor: recurring_subtotal,
        discount_bps: plan.subscribe_discount_bps,
        discount_minor,
        credit_balance_minor: Paise::ZERO,
        tax_inclusive: plan.tax_inclusive,
        seller_state_code: tax_ctx.seller_state_code,
        buyer_state_code: tax_ctx.buyer_state_code,
        buyer_gstin: tax_ctx.buyer_gstin,
        dunning_attempt: 0,
        max_dunning_attempts: plan.max_dunning_attempts,
        past_due_since_ms: None,
        grace_ends_at_ms: None,
        next_retry_at_ms: None,
        last_error_code: None,
        last_error_message: None,
        items,
        metadata,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let mut stmts = Vec::with_capacity(4 + sub.items.len());
    stmts.push(insert_subscription_stmt(&sub, &meta_json, art.portal_hmac.as_deref(), art.portal_exp));
    for it in &sub.items {
        stmts.push(SubscriptionRepository::insert_sub_item_stmt(it, now_ms));
    }
    if let Some(ref c) = art.cycle {
        stmts.push(SubscriptionCycleRepository::insert_cycle_stmt(c));
    }
    if let Some(ref inv) = art.invoice {
        stmts.push(SubscriptionCycleRepository::insert_invoice_stmt(inv)?);
    }
    let audit = build_event_dto(
        ctx, &sub.id, art.cycle.as_ref().map(|c| &c.id), "subscription.created",
        &format!("Subscribed to {}", plan.slug), Map::new(), now_ms,
    );
    stmts.push(SubscriptionCycleRepository::insert_event_stmt(&audit)?);

    let ev = DomainEvent::SubscriptionCreated {
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub.id.clone(),
        customer_id,
        plan_id: plan.id,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;

    Ok(SubscribeOutcome {
        subscription: sub,
        initial_cycle: art.cycle,
        initial_invoice: art.invoice,
        portal_client_secret: art.portal_plain,
    })
}
