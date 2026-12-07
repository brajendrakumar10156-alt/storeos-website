//! Plan Switching, Estimate Preview & Item Qty Modifications (`service_lifecycle_switches.rs`).

use crate::engine_tax_invoice::compute_synthetic_charge_bill;
use crate::inputs::{
    EstimatePlanSwitchInput, SwitchPlanInput, UpdateSubscriptionItemsInput,
};
use crate::models::{
    CustomerSubscriptionDto, PlanItemKind, SubscriptionItemDto, SubscriptionPlanDto,
    SubscriptionStatus,
};
use crate::models_ops::{
    ProrationBehavior, SubscriptionCycleDto, SubscriptionEstimateDto, SubscriptionInvoiceDto,
};
use crate::repository::SubscriptionRepository;
use crate::service::{
    assert_sub_customer_scope, compute_items_subtotal_and_discount, guard_sub_read,
    guard_sub_write, resolve_seller_tax_context,
};
use crate::service_lifecycle_proration::apply_item_and_plan_change;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, Paise, RequestContext, SubscriptionId, SubscriptionItemId};
use storeos_mod_common::{compute_proration_delta, is_storefront_actor};

fn build_target_items_for_switch(
    sub: &CustomerSubscriptionDto,
    target_plan: &SubscriptionPlanDto,
    qty_override: Option<u32>,
) -> Result<Vec<SubscriptionItemDto>, EngineError> {
    let q = qty_override.unwrap_or(1).max(1);
    if target_plan.items.is_empty() {
        return Ok(vec![SubscriptionItemDto {
            id: SubscriptionItemId::new(),
            shop_id: sub.shop_id.clone(),
            subscription_id: sub.id.clone(),
            plan_item_id: None,
            item_kind: PlanItemKind::BaseItem,
            product_id: target_plan.primary_product_id.clone(),
            variant_id: target_plan.primary_variant_id.clone(),
            title: target_plan.name.clone(),
            hsn_sac_code: target_plan.hsn_sac_code.clone(),
            is_service: target_plan.is_service,
            qty: q,
            unit_amount_minor: target_plan.base_amount_minor,
            gst_rate_bps: target_plan.gst_rate_bps,
            is_active: true,
        }]);
    }
    target_plan
        .items
        .iter()
        .map(|pi| {
            let item_qty = if pi.item_kind == PlanItemKind::BaseItem {
                pi.default_qty.checked_mul(q).ok_or(EngineError::MathOverflow)?
            } else {
                pi.default_qty
            };
            if item_qty < pi.min_qty || item_qty > pi.max_qty {
                return Err(EngineError::Validation {
                    code: "INVALID_ITEM_QTY",
                    message: format!("Quantity {item_qty} outside bounds {}..={}", pi.min_qty, pi.max_qty),
                });
            }
            Ok(SubscriptionItemDto {
                id: SubscriptionItemId::new(),
                shop_id: sub.shop_id.clone(),
                subscription_id: sub.id.clone(),
                plan_item_id: Some(pi.id.clone()),
                item_kind: pi.item_kind,
                product_id: pi.product_id.clone(),
                variant_id: pi.variant_id.clone(),
                title: pi.title.clone(),
                hsn_sac_code: pi.hsn_sac_code.clone(),
                is_service: pi.is_service,
                qty: item_qty,
                unit_amount_minor: pi.unit_amount_minor,
                gst_rate_bps: pi.gst_rate_bps,
                is_active: true,
            })
        })
        .collect()
}

pub async fn estimate_plan_switch(
    store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
    input: EstimatePlanSwitchInput, now_ms: i64,
) -> Result<SubscriptionEstimateDto, EngineError> {
    guard_sub_read(ctx, "store_subscription", "subscription", "read")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "estimate_plan_switch")?;
    let target = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &input.target_plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: input.target_plan_id.to_string() })?;
    if target.currency_code != sub.currency_code {
        return Err(EngineError::Validation { code: "CURRENCY_MISMATCH", message: "Plan currency mismatch".into() });
    }
    let new_items = build_target_items_for_switch(&sub, &target, input.new_qty)?;
    let (new_subtotal, new_disc) = compute_items_subtotal_and_discount(&new_items, target.subscribe_discount_bps)?;
    let old_net = sub.recurring_subtotal_minor.0.saturating_sub(sub.discount_minor.0).max(0);
    let new_net = new_subtotal.0.saturating_sub(new_disc.0).max(0);

    let tax_ctx = resolve_seller_tax_context(
        store, &ctx.shop_id, Some(&sub.seller_state_code), Some(&sub.buyer_state_code), sub.buyer_gstin.as_deref(),
    )
    .await?;

    let (unused_old, rem_new, delta_signed, credit_gen, credit_app, taxable, cgst, sgst, igst, ro, immediate_due) =
        if input.proration_behavior == ProrationBehavior::ImmediateChargeOrCredit
            && sub.status == SubscriptionStatus::Active
            && now_ms >= sub.current_period_start_ms
            && now_ms < sub.current_period_end_ms
        {
            let pr = compute_proration_delta(
                Paise(old_net), Paise(new_net), sub.current_period_start_ms, now_ms, sub.current_period_end_ms,
            )?;
            if pr.net_delta_minor > 0 {
                let b = compute_synthetic_charge_bill(
                    &ctx.shop_id, &sub.id, target.primary_product_id, "Plan Upgrade Proration",
                    &target.hsn_sac_code, target.is_service, target.gst_rate_bps,
                    Paise(pr.net_delta_minor), target.tax_inclusive, &sub.seller_state_code,
                    &sub.buyer_state_code, tax_ctx.force_zero_gst, sub.credit_balance_minor,
                )?;
                (
                    pr.unused_old_credit_minor, pr.remaining_new_cost_minor,
                    pr.net_delta_minor, Paise::ZERO, b.proration_credit_applied_minor,
                    b.taxable_minor, b.cgst_minor, b.sgst_minor, b.igst_minor, b.round_off_minor,
                    b.total_due_minor,
                )
            } else {
                (
                    pr.unused_old_credit_minor, pr.remaining_new_cost_minor,
                    pr.net_delta_minor, pr.credit_carry_forward_minor, Paise::ZERO,
                    Paise::ZERO, Paise::ZERO, Paise::ZERO, Paise::ZERO, 0, Paise::ZERO,
                )
            }
        } else {
            (Paise::ZERO, Paise::ZERO, 0, Paise::ZERO, Paise::ZERO, Paise::ZERO, Paise::ZERO, Paise::ZERO, Paise::ZERO, 0, Paise::ZERO)
        };

    Ok(SubscriptionEstimateDto {
        plan_id: target.id,
        currency_code: sub.currency_code,
        recurring_subtotal_minor: new_subtotal,
        discount_minor: new_disc,
        unused_old_credit_minor: unused_old,
        remaining_new_cost_minor: rem_new,
        proration_delta_minor: delta_signed,
        credit_generated_minor: credit_gen,
        credit_applied_minor: credit_app,
        taxable_minor: taxable,
        cgst_minor: cgst,
        sgst_minor: sgst,
        igst_minor: igst,
        round_off_minor: ro,
        immediate_payable_minor: immediate_due,
        next_cycle_estimated_minor: Paise(new_net),
    })
}

pub async fn switch_subscription_plan(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub_id: &SubscriptionId, input: SwitchPlanInput, invoice_prefix: &str, now_ms: i64,
) -> Result<(CustomerSubscriptionDto, Option<SubscriptionCycleDto>, Option<SubscriptionInvoiceDto>), EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "switch_subscription_plan")?;
    if sub.version != input.expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    if !matches!(sub.status, SubscriptionStatus::Active | SubscriptionStatus::Trialing) {
        return Err(EngineError::InvalidStateTransition {
            entity: "customer_subscription", from: sub.status.as_str().into(), to: "PLAN_SWITCH".into(),
        });
    }
    let old_plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;
    if is_storefront_actor(&ctx.actor) && !old_plan.allow_buyer_plan_switch {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "plan_switch_disabled".into() });
    }
    let target = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &input.target_plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: input.target_plan_id.to_string() })?;
    if !target.is_active || (is_storefront_actor(&ctx.actor) && !target.is_public) {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "target_plan_unavailable".into() });
    }
    if target.currency_code != sub.currency_code {
        return Err(EngineError::Validation { code: "CURRENCY_MISMATCH", message: "Target plan currency mismatch".into() });
    }
    let new_items = build_target_items_for_switch(&sub, &target, input.new_qty)?;
    apply_item_and_plan_change(
        store, sink, ctx, &sub, Some(&target), new_items, input.expected_version, input.proration_behavior,
        invoice_prefix, now_ms,
    )
    .await
}

pub async fn update_subscription_items(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    sub_id: &SubscriptionId, input: UpdateSubscriptionItemsInput, invoice_prefix: &str, now_ms: i64,
) -> Result<(CustomerSubscriptionDto, Option<SubscriptionCycleDto>, Option<SubscriptionInvoiceDto>), EngineError> {
    guard_sub_write(ctx, "store_subscription", "subscription", "update")?;
    let sub = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sub_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "customer_subscription".into(), id: sub_id.to_string() })?;
    assert_sub_customer_scope(ctx, &sub.customer_id, "update_subscription_items")?;
    if sub.version != input.expected_version {
        return Err(EngineError::Conflict { message: "Subscription version mismatch".into() });
    }
    if !matches!(sub.status, SubscriptionStatus::Active | SubscriptionStatus::Trialing) {
        return Err(EngineError::InvalidStateTransition {
            entity: "customer_subscription", from: sub.status.as_str().into(), to: "UPDATE_ITEMS".into(),
        });
    }
    let plan = SubscriptionRepository::find_plan_by_id(store, &ctx.shop_id, &sub.plan_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_plan".into(), id: sub.plan_id.to_string() })?;
    let is_storefront = is_storefront_actor(&ctx.actor);
    if input.items.is_empty() {
        return Err(EngineError::Validation { code: "EMPTY_ITEMS", message: "At least one item required".into() });
    }
    let mut new_items = Vec::with_capacity(input.items.len());
    for ov in &input.items {
        let Some(ref pid) = ov.plan_item_id else {
            return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "unlisted_item".into() });
        };
        let pi = plan.items.iter().find(|p| &p.id == pid).ok_or_else(|| {
            EngineError::Validation { code: "UNKNOWN_PLAN_ITEM", message: "Unknown plan_item_id".into() }
        })?;
        if is_storefront && (ov.unit_amount_minor.is_some() || ov.gst_rate_bps.is_some()) {
            return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "price_override_denied".into() });
        }
        if ov.qty < pi.min_qty || ov.qty > pi.max_qty {
            return Err(EngineError::Validation { code: "INVALID_ITEM_QTY", message: "Quantity out of range".into() });
        }
        new_items.push(SubscriptionItemDto {
            id: SubscriptionItemId::new(),
            shop_id: sub.shop_id.clone(),
            subscription_id: sub.id.clone(),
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
    apply_item_and_plan_change(
        store, sink, ctx, &sub, None, new_items, input.expected_version, input.proration_behavior,
        invoice_prefix, now_ms,
    )
    .await
}
