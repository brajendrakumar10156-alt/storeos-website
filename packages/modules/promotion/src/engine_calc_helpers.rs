//! Line filtering, standard/FlexiRate/PriceSack/PercentWithCap allocation helpers
//! for the 5-lane promotion waterfall engine.

use crate::engine_bundles::{
    apply_buy_get_promo, apply_set_bundle_promo, apply_tiered_slab_promo,
    build_auto_gift_recommendation, largest_remainder_allocate,
};
use crate::engine_calc_fx_budget::{ResolvedFxParams, SpeculativeWorkspace};
use crate::engine_calc_special::{
    apply_payment_offer_promo, apply_shipping_promo, build_applied_breakdown,
    finalize_bundle_outcome,
};
use crate::engine_calc_targeting::{
    ast_has_line_predicates, compute_every_nth_allocations, filter_lines_by_ast,
    max_disc_for_margin_guard,
};
use crate::engine_rules::{eval_flat_rules, is_line_eligible_for_promo, EvalWorkingLine};
use crate::engine_slabs::apply_line_deduction;
use crate::models::{
    AllocationKind, CalcKind, PromoBitmask, PromoType, PromotionAggregate,
    PromotionAppMethodRecord, PromotionLane, RuleScope, TargetSelection, TargetType,
};
use crate::models_eval::{AppliedPromotionBreakdown, LineDiscountDelta};
use crate::models_inputs::PromotionEvalContext;
use std::collections::HashMap;
use storeos_kernel::types::{EngineError, Paise};

pub fn eligible_line_indices_for_promo(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    running_subtotal_minor: i64,
    working: &[EvalWorkingLine<'_>],
) -> Vec<usize> {
    let p = &agg.promotion;
    let base_indices: Vec<usize> = working
        .iter()
        .enumerate()
        .filter(|(_, w)| is_line_eligible_for_promo(p, w.input))
        .map(|(i, _)| i)
        .collect();
    if base_indices.is_empty() {
        return base_indices;
    }

    let has_target_rules = agg.rules.iter().any(|r| r.scope == RuleScope::TargetRule);
    let target_filtered: Vec<usize> = if has_target_rules {
        base_indices
            .into_iter()
            .filter(|&i| {
                working.get(i).is_some_and(|w| {
                    eval_flat_rules(
                        ctx,
                        p,
                        running_subtotal_minor,
                        std::slice::from_ref(w),
                        &agg.rules,
                        RuleScope::TargetRule,
                    )
                })
            })
            .collect()
    } else {
        base_indices
    };

    let target_type = agg.app_method.as_ref().map(|a| a.target_type);
    if target_type == Some(TargetType::Items)
        && let Some(ast) = &p.rule_ast
        && ast_has_line_predicates(ast)
    {
        return filter_lines_by_ast(ctx, p, running_subtotal_minor, working, &target_filtered, ast);
    }
    target_filtered
}

pub fn apply_standard_or_special_promo(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    fx: &ResolvedFxParams,
    ws: &mut SpeculativeWorkspace<'_>,
    avail_stock: &HashMap<String, i64>,
) -> Result<Option<AppliedPromotionBreakdown>, EngineError> {
    let p = &agg.promotion;
    if p.lane == PromotionLane::Shipping {
        return apply_shipping_promo(ctx, agg, fx, ws);
    }
    if p.lane == PromotionLane::PaymentOffer || p.promo_type == PromoType::PaymentOffer {
        return apply_payment_offer_promo(ctx, agg, fx, ws);
    }
    if p.promo_type == PromoType::BuyGet {
        let out = apply_buy_get_promo(ctx, agg, &mut ws.working)?;
        return Ok(finalize_bundle_outcome(agg, fx, ws, out));
    }
    if p.promo_type == PromoType::SetBundle {
        let out = apply_set_bundle_promo(ctx, agg, &mut ws.working)?;
        return Ok(finalize_bundle_outcome(agg, fx, ws, out));
    }
    if p.promo_type == PromoType::TieredScheme
        || agg
            .app_method
            .as_ref()
            .is_some_and(|a| a.calc_kind == CalcKind::TieredSlab)
    {
        let out = apply_tiered_slab_promo(ctx, agg, &mut ws.working, avail_stock)?;
        return Ok(finalize_bundle_outcome(agg, fx, ws, out));
    }
    if p.promo_type == PromoType::AutoGift {
        if let Some(gift) = build_auto_gift_recommendation(agg, &ws.working, avail_stock) {
            ws.gift_recommendations.push(gift);
            return Ok(Some(build_applied_breakdown(agg, fx, 0, 0, 0, false, &[])));
        }
        return Ok(None);
    }

    let Some(am) = &agg.app_method else {
        return Ok(None);
    };
    let subtotal = ws.merchandise_subtotal();
    let indices = eligible_line_indices_for_promo(ctx, agg, subtotal, &ws.working);
    if indices.is_empty() {
        return Ok(None);
    }

    let allocs = compute_line_allocations(am, p.is_tax_inclusive, fx, ws, &indices)?;
    let mut total_pay = 0_i64;
    let mut total_ex = 0_i64;
    let mut line_deltas = Vec::new();
    for (pos, &idx) in indices.iter().enumerate() {
        let raw_disc = allocs.get(pos).copied().unwrap_or(0);
        if raw_disc <= 0 {
            continue;
        }
        let Some(w) = ws.working.get_mut(idx) else {
            continue;
        };
        let cap_base = if p.is_tax_inclusive {
            ws.inc_remaining.get(idx).copied().unwrap_or(0)
        } else {
            w.running_total_minor
        };
        let mut desired = raw_disc.min(cap_base);
        if p.bitmask.contains(PromoBitmask::MIN_MARGIN_GUARD) && am.margin_value > 0 {
            desired = desired.min(max_disc_for_margin_guard(p.is_tax_inclusive, am, fx, w)?);
        }
        if desired <= 0 {
            continue;
        }
        let (disc, ex) = apply_line_deduction(w, desired, p.is_tax_inclusive)?;
        if disc <= 0 {
            continue;
        }
        if let Some(inc) = ws.inc_remaining.get_mut(idx) {
            *inc = w.tax_inclusive_total_minor;
        }
        total_pay = total_pay.saturating_add(disc);
        total_ex = total_ex.saturating_add(ex);
        line_deltas.push(LineDiscountDelta {
            line_id: w.input.line_id.clone(),
            seller_id: w.input.seller_id.clone(),
            promotion_id: p.id.clone(),
            payable_discount_minor: disc,
            ex_tax_discount_minor: ex,
            discounted_qty: w.input.quantity,
            free_shipping_granted: false,
        });
    }
    if total_pay <= 0 {
        return Ok(None);
    }
    let breakdown = build_applied_breakdown(agg, fx, total_pay, total_ex, 0, false, &line_deltas);
    ws.line_deltas.extend(line_deltas);
    Ok(Some(breakdown))
}

fn compute_line_allocations(
    am: &PromotionAppMethodRecord,
    is_tax_inclusive: bool,
    fx: &ResolvedFxParams,
    ws: &SpeculativeWorkspace<'_>,
    indices: &[usize],
) -> Result<Vec<i64>, EngineError> {
    let weights: Vec<i64> = indices
        .iter()
        .map(|&i| {
            if is_tax_inclusive {
                ws.inc_remaining.get(i).copied().unwrap_or(0)
            } else {
                ws.working.get(i).map_or(0, |w| w.running_total_minor)
            }
        })
        .collect();
    let total_w: i64 = weights.iter().fold(0_i64, |a, &b| a.saturating_add(b));
    if total_w <= 0 {
        return Ok(vec![0; indices.len()]);
    }

    if am.target_selection == TargetSelection::EveryNth && am.calc_kind != CalcKind::FlexiRate {
        return compute_every_nth_allocations(am, fx, ws, indices, &weights);
    }

    match am.calc_kind {
        CalcKind::Fixed => {
            if am.allocation == Some(AllocationKind::Each) {
                let mut raw: Vec<i64> = indices
                    .iter()
                    .enumerate()
                    .map(|(pos, &i)| {
                        let q = ws.working.get(i).map_or(0, |w| w.input.quantity.max(0));
                        fx.value_minor
                            .max(0)
                            .saturating_mul(q)
                            .min(weights.get(pos).copied().unwrap_or(0))
                    })
                    .collect();
                if let Some(mq) = am.max_quantity
                    && mq >= 0
                    && am.target_selection == TargetSelection::Proportional
                {
                    let total_q: i64 = indices
                        .iter()
                        .filter_map(|&i| ws.working.get(i))
                        .map(|w| w.input.quantity.max(0))
                        .sum();
                    if total_q > mq && total_q > 0 {
                        let raw_sum: i64 = raw.iter().fold(0_i64, |a, &b| a.saturating_add(b));
                        let cap = Paise(raw_sum)
                            .mul_bps_half_up(u32::try_from((mq * 10_000) / total_q).unwrap_or(10_000))?
                            .0;
                        raw = largest_remainder_allocate(cap, &raw)?;
                    }
                }
                Ok(raw)
            } else {
                largest_remainder_allocate(fx.value_minor.max(0), &weights)
            }
        }
        CalcKind::Percentage | CalcKind::PercentWithCap => {
            let mut per_line = Vec::with_capacity(weights.len());
            for &w in &weights {
                per_line.push(Paise(w).mul_bps_half_up(u32::from(am.rate_bps))?.0);
            }
            let sum_raw: i64 = per_line.iter().fold(0_i64, |a, &b| a.saturating_add(b));
            if let Some(cap) = fx.max_discount_minor
                && sum_raw > cap.max(0)
            {
                return largest_remainder_allocate(cap.max(0), &weights);
            }
            Ok(per_line)
        }
        CalcKind::FixedUnitPrice => Ok(indices
            .iter()
            .enumerate()
            .map(|(pos, &i)| {
                let w_amt = weights.get(pos).copied().unwrap_or(0);
                let qty = ws.working.get(i).map_or(0, |w| w.input.quantity.max(0));
                if qty <= 0 {
                    0
                } else {
                    let target_total = fx.value_minor.max(0).saturating_mul(qty);
                    w_amt.saturating_sub(target_total).max(0)
                }
            })
            .collect()),
        CalcKind::FlexiRate => compute_flexi_rate(am, fx, ws, indices, &weights),
        CalcKind::PriceSack => {
            if total_w >= fx.threshold_minor {
                let sack_amt = if fx.value_minor > 0 {
                    fx.value_minor
                } else {
                    Paise(total_w).mul_bps_half_up(u32::from(am.rate_bps))?.0
                };
                largest_remainder_allocate(sack_amt.max(0), &weights)
            } else {
                Ok(vec![0; indices.len()])
            }
        }
        CalcKind::TieredSlab => Ok(vec![0; indices.len()]),
    }
}

fn compute_flexi_rate(
    am: &PromotionAppMethodRecord,
    fx: &ResolvedFxParams,
    ws: &SpeculativeWorkspace<'_>,
    indices: &[usize],
    weights: &[i64],
) -> Result<Vec<i64>, EngineError> {
    let mut unit_slots: Vec<(usize, i64)> = Vec::new();
    for (pos, &idx) in indices.iter().enumerate() {
        let Some(w) = ws.working.get(idx) else {
            continue;
        };
        let qty = w.input.quantity.max(0);
        if qty <= 0 {
            continue;
        }
        let unit_rem = weights.get(pos).copied().unwrap_or(0) / qty;
        for _ in 0..qty {
            unit_slots.push((pos, unit_rem));
        }
    }
    match am.target_selection {
        TargetSelection::CheapestFirst => {
            unit_slots.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        }
        _ => {
            unit_slots.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }
    }
    if let Some(mq) = am.max_quantity
        && mq >= 0
    {
        unit_slots.truncate(usize::try_from(mq).unwrap_or(usize::MAX));
    }
    let mut per_pos = vec![0_i64; indices.len()];
    for (unit_ord, (pos, unit_rem)) in unit_slots.into_iter().enumerate() {
        let off = if unit_ord == 0 {
            fx.first_item_value.max(0)
        } else {
            fx.additional_item_value.max(0)
        }
        .min(unit_rem);
        if let Some(slot) = per_pos.get_mut(pos) {
            *slot = slot.saturating_add(off);
        }
    }
    for (pos, &w) in weights.iter().enumerate() {
        if let Some(slot) = per_pos.get_mut(pos) {
            *slot = (*slot).min(w);
        }
    }
    Ok(per_pos)
}
