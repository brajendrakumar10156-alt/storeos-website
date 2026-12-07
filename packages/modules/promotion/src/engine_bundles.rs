//! Structured multi-item bundle & BOGO promotion evaluator (`BuyXGetY` non-target-first
//! reservation + `PromotionSetGroup` `Horizontal`/`Vertical` packagers).

use crate::engine_rules::{eval_ast_node, eval_flat_rules, is_line_eligible_for_promo, EvalWorkingLine};
pub use crate::engine_slabs::{
    apply_line_deduction, apply_tiered_slab_promo, build_auto_gift_recommendation,
    extract_ex_tax_discount, largest_remainder_allocate,
};
use crate::models::{
    CalcKind, PickerMode, PromotionAggregate, RuleScope, SetDiscountScope, SetPackagerKey,
    SetSorterKey, TargetSelection,
};
use crate::models_eval::{GiftLineRecommendation, LineDiscountDelta};
use crate::models_inputs::PromotionEvalContext;
use std::collections::{HashMap, HashSet};
use storeos_kernel::types::{EngineError, Paise};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BundleCalcOutcome {
    pub line_deltas: Vec<LineDiscountDelta>,
    pub gift_recommendations: Vec<GiftLineRecommendation>,
    pub total_payable_discount_minor: i64,
    pub total_ex_tax_discount_minor: i64,
}

/// Evaluates `BuyXGetY`, reserving non-target-eligible buy units BEFORE dual-eligible units so
/// reward targets aren't accidentally starved, and updates `remaining_buy_qty`/`remaining_target_qty`.
pub fn apply_buy_get_promo(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    working: &mut [EvalWorkingLine<'_>],
) -> Result<BundleCalcOutcome, EngineError> {
    let p = &agg.promotion;
    let Some(am) = &agg.app_method else {
        return Ok(BundleCalcOutcome::default());
    };
    let buy_min_qty = am.buy_rules_min_quantity.unwrap_or(1).max(1);
    let apply_to_qty = am.apply_to_quantity.unwrap_or(1).max(1);
    let max_reward_qty = am.max_quantity.unwrap_or(apply_to_qty).max(1);

    let mut buy_indices = Vec::new();
    let mut target_indices = Vec::new();
    for (idx, w) in working.iter().enumerate() {
        if !is_line_eligible_for_promo(p, w.input) {
            continue;
        }
        let slice = std::slice::from_ref(w);
        if eval_flat_rules(ctx, p, w.running_total_minor, slice, &agg.rules, RuleScope::BuyRule) {
            buy_indices.push(idx);
        }
        if eval_flat_rules(
            ctx,
            p,
            w.running_total_minor,
            slice,
            &agg.rules,
            RuleScope::TargetRule,
        ) {
            target_indices.push(idx);
        }
    }
    if buy_indices.is_empty() || target_indices.is_empty() {
        return Ok(BundleCalcOutcome::default());
    }

    let target_set: HashSet<usize> = target_indices.iter().copied().collect();
    buy_indices.sort_by(|&a, &b| {
        let a_dual = target_set.contains(&a);
        let b_dual = target_set.contains(&b);
        a_dual
            .cmp(&b_dual)
            .then_with(|| unit_price_of(working.get(a)).cmp(&unit_price_of(working.get(b))))
            .then_with(|| a.cmp(&b))
    });

    let mut buy_reserved: HashMap<usize, i64> = HashMap::new();
    let mut acc_buy = 0_i64;
    for &idx in &buy_indices {
        if acc_buy >= buy_min_qty {
            break;
        }
        let avail = working.get(idx).map_or(0, |w| w.remaining_buy_qty);
        if avail <= 0 {
            continue;
        }
        let take = avail.min(buy_min_qty.saturating_sub(acc_buy));
        if take > 0 {
            buy_reserved.insert(idx, take);
            acc_buy = acc_buy.saturating_add(take);
        }
    }
    if acc_buy < buy_min_qty {
        return Ok(BundleCalcOutcome::default());
    }

    target_indices.sort_by(|&a, &b| compare_target_indices(working, a, b, am.target_selection));

    let mut planned_targets: Vec<(usize, i64, i64)> = Vec::new();
    let mut rem_needed = apply_to_qty.min(max_reward_qty);
    let mut remaining_cap = am.max_discount_minor.unwrap_or(i64::MAX);

    for &idx in &target_indices {
        if rem_needed <= 0 || remaining_cap <= 0 {
            break;
        }
        let Some(w) = working.get(idx) else {
            continue;
        };
        if w.input.quantity <= 0
            || (p.is_tax_inclusive && w.tax_inclusive_total_minor <= 0)
            || (!p.is_tax_inclusive && w.running_total_minor <= 0)
        {
            continue;
        }
        let used_in_buy = if p.allow_buy_item_as_target {
            0
        } else {
            buy_reserved.get(&idx).copied().unwrap_or(0)
        };
        let avail_target = w.remaining_target_qty.saturating_sub(used_in_buy).max(0);
        let take_qty = avail_target.min(rem_needed);
        if take_qty <= 0 {
            continue;
        }
        let rem_total = if p.is_tax_inclusive {
            w.tax_inclusive_total_minor
        } else {
            w.running_total_minor
        };
        let unit_base = rem_total / w.input.quantity;
        let app_base = unit_base.saturating_mul(take_qty).min(rem_total);
        let raw_disc = match am.calc_kind {
            CalcKind::Fixed => am.value_minor.saturating_mul(take_qty).min(app_base),
            _ => Paise(app_base)
                .mul_bps_half_up(u32::from(am.rate_bps))?
                .0
                .min(app_base),
        };
        let clamped_disc = raw_disc.min(remaining_cap);
        if clamped_disc > 0 {
            planned_targets.push((idx, take_qty, clamped_disc));
            rem_needed = rem_needed.saturating_sub(take_qty);
            remaining_cap = remaining_cap.saturating_sub(clamped_disc);
        }
    }

    if planned_targets.is_empty() {
        return Ok(BundleCalcOutcome::default());
    }

    for (b_idx, qty) in buy_reserved {
        if let Some(w) = working.get_mut(b_idx) {
            w.remaining_buy_qty = w.remaining_buy_qty.saturating_sub(qty).max(0);
            if !p.allow_buy_item_as_target {
                w.remaining_target_qty = w.remaining_target_qty.saturating_sub(qty).max(0);
            }
        }
    }

    let mut outcome = BundleCalcOutcome::default();
    for (t_idx, qty, raw_disc) in planned_targets {
        if let Some(w) = working.get_mut(t_idx) {
            let (disc, ex) = apply_line_deduction(w, raw_disc, p.is_tax_inclusive)?;
            w.remaining_target_qty = w.remaining_target_qty.saturating_sub(qty).max(0);
            w.remaining_buy_qty = w.remaining_buy_qty.saturating_sub(qty).max(0);
            if disc > 0 {
                outcome.total_payable_discount_minor =
                    outcome.total_payable_discount_minor.saturating_add(disc);
                outcome.total_ex_tax_discount_minor =
                    outcome.total_ex_tax_discount_minor.saturating_add(ex);
                outcome.line_deltas.push(LineDiscountDelta {
                    line_id: w.input.line_id.clone(),
                    seller_id: w.input.seller_id.clone(),
                    promotion_id: p.id.clone(),
                    payable_discount_minor: disc,
                    ex_tax_discount_minor: ex,
                    discounted_qty: qty,
                    free_shipping_granted: false,
                });
            }
        }
    }
    Ok(outcome)
}

type SetSlot = (usize, i64);
type SetPackage = Vec<SetSlot>;

/// Evaluates `PromotionSetGroup` multi-bucket sets supporting `Horizontal` vs `Vertical` pickers
/// and `WholeSet` vs `ThisGroupOnly` scoping.
pub fn apply_set_bundle_promo(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    working: &mut [EvalWorkingLine<'_>],
) -> Result<BundleCalcOutcome, EngineError> {
    let p = &agg.promotion;
    let Some(am) = &agg.app_method else {
        return Ok(BundleCalcOutcome::default());
    };
    if agg.set_groups.is_empty() {
        return Ok(BundleCalcOutcome::default());
    }

    type GroupUnitPool = Vec<(usize, i64, i64)>;
    let mut group_pools: Vec<(&crate::models::PromotionSetGroupDto, GroupUnitPool)> =
        Vec::with_capacity(agg.set_groups.len());
    for group in &agg.set_groups {
        let mut pool: Vec<(usize, i64, i64)> = Vec::new();
        for (idx, w) in working.iter().enumerate() {
            if !is_line_eligible_for_promo(p, w.input) || w.input.quantity <= 0 {
                continue;
            }
            let slice = std::slice::from_ref(w);
            let ok = group.filter_rules.as_ref().is_none_or(|ast| {
                eval_ast_node(ctx, Some(p), w.running_total_minor, slice, Some(0), ast)
            });
            if !ok {
                continue;
            }
            let unit_p = match group.packager_key {
                SetPackagerKey::PriceUnitGross => w.tax_inclusive_total_minor / w.input.quantity,
                SetPackagerKey::PriceUnitNet => w.running_total_minor / w.input.quantity,
                SetPackagerKey::Count => {
                    if p.is_tax_inclusive {
                        w.tax_inclusive_total_minor / w.input.quantity
                    } else {
                        w.running_total_minor / w.input.quantity
                    }
                }
            };
            for unit_ord in 0..w.input.quantity {
                pool.push((idx, unit_ord, unit_p));
            }
        }
        match group.sorter_key {
            SetSorterKey::PriceAsc => {
                pool.sort_by(|a, b| a.2.cmp(&b.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
            }
            SetSorterKey::PriceDesc => {
                pool.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
            }
        }
        group_pools.push((group, pool));
    }
    group_pools.sort_by_key(|(g, pool)| (g.filter_rules.is_none(), pool.len(), g.sort_order));

    let only_some = agg
        .set_groups
        .iter()
        .any(|g| g.discount_scope == SetDiscountScope::ThisGroupOnly);
    let mut consumed_units: HashSet<(usize, i64)> = HashSet::new();
    let mut sets: Vec<SetPackage> = Vec::new();
    loop {
        let mut set_claimed: Vec<(usize, i64)> = Vec::new();
        let mut combined = Vec::new();
        let mut complete = true;
        for (group, pool) in &group_pools {
            let mut cur_pkg: Vec<(usize, i64, i64)> = Vec::new();
            let mut cur_acc = 0_i64;
            for &slot in pool {
                if consumed_units.contains(&(slot.0, slot.1))
                    || set_claimed.contains(&(slot.0, slot.1))
                {
                    continue;
                }
                cur_pkg.push(slot);
                cur_acc = match group.packager_key {
                    SetPackagerKey::Count => cur_acc.saturating_add(1),
                    SetPackagerKey::PriceUnitGross | SetPackagerKey::PriceUnitNet => {
                        cur_acc.saturating_add(slot.2)
                    }
                };
                if cur_acc >= group.min_value.max(1) {
                    break;
                }
            }
            if cur_acc < group.min_value.max(1) {
                complete = false;
                break;
            }
            let mut pkg_slots = Vec::with_capacity(cur_pkg.len());
            for (li, uo, up) in cur_pkg {
                set_claimed.push((li, uo));
                pkg_slots.push((li, up));
            }
            if !only_some || group.discount_scope == SetDiscountScope::ThisGroupOnly {
                combined.extend(pkg_slots);
            }
        }
        if !complete {
            break;
        }
        consumed_units.extend(set_claimed);
        sets.push(combined);
    }
    if sets.is_empty() {
        return Ok(BundleCalcOutcome::default());
    }

    let nth_step = am.apply_every_nth.unwrap_or(2).max(1) as usize;
    let picked_groups: Vec<SetPackage> = match am.picker_mode {
        PickerMode::Horizontal => {
            let mut merged: SetPackage = sets.into_iter().flatten().collect();
            sort_slots(working, &mut merged, am.target_selection);
            if am.target_selection == TargetSelection::EveryNth {
                merged = merged
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| (i + 1) % nth_step == 0)
                    .map(|(_, s)| s)
                    .collect();
            }
            if let Some(mq) = am.max_quantity
                && mq >= 0
            {
                merged.truncate(usize::try_from(mq).unwrap_or(usize::MAX));
            }
            vec![merged]
        }
        PickerMode::Vertical => sets
            .into_iter()
            .map(|mut s| {
                sort_slots(working, &mut s, am.target_selection);
                if am.target_selection == TargetSelection::EveryNth {
                    s = s
                        .into_iter()
                        .enumerate()
                        .filter(|(i, _)| (i + 1) % nth_step == 0)
                        .map(|(_, x)| x)
                        .collect();
                }
                if let Some(mq) = am.max_quantity
                    && mq >= 0
                {
                    s.truncate(usize::try_from(mq).unwrap_or(usize::MAX));
                }
                s
            })
            .collect(),
    };

    let mut qty_by_line: HashMap<usize, (i64, i64)> = HashMap::new();
    for pkg in picked_groups {
        for (line_idx, unit_price) in pkg {
            let entry = qty_by_line.entry(line_idx).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.saturating_add(unit_price);
        }
    }

    let mut outcome = BundleCalcOutcome::default();
    let mut cap_left = am.max_discount_minor.unwrap_or(i64::MAX);
    let mut sorted_lines: Vec<(usize, (i64, i64))> = qty_by_line.into_iter().collect();
    sorted_lines.sort_by_key(|a| a.0);

    let line_weights: Vec<i64> = sorted_lines
        .iter()
        .map(|&(line_idx, (_, base_sum))| {
            working.get(line_idx).map_or(0, |w| {
                let rem = if p.is_tax_inclusive {
                    w.tax_inclusive_total_minor
                } else {
                    w.running_total_minor
                };
                base_sum.min(rem)
            })
        })
        .collect();
    let fixed_allocs = if am.calc_kind == CalcKind::Fixed {
        let capped_target = am.value_minor.max(0).min(cap_left);
        largest_remainder_allocate(capped_target, &line_weights)?
    } else {
        Vec::new()
    };

    for (pos, (line_idx, (qty, base_sum))) in sorted_lines.into_iter().enumerate() {
        if cap_left <= 0 {
            break;
        }
        let Some(w) = working.get_mut(line_idx) else {
            continue;
        };
        let rem = if p.is_tax_inclusive {
            w.tax_inclusive_total_minor
        } else {
            w.running_total_minor
        };
        let safe_base = base_sum.min(rem);
        let raw_disc = match am.calc_kind {
            CalcKind::Fixed => fixed_allocs.get(pos).copied().unwrap_or(0).min(safe_base),
            CalcKind::FixedUnitPrice => safe_base.saturating_sub(am.value_minor.saturating_mul(qty)).max(0),
            _ => Paise(safe_base).mul_bps_half_up(u32::from(am.rate_bps))?.0,
        };
        let desired = raw_disc.min(rem).min(cap_left);
        let (disc, ex) = apply_line_deduction(w, desired, p.is_tax_inclusive)?;
        if disc > 0 {
            cap_left = cap_left.saturating_sub(disc);
            outcome.total_payable_discount_minor =
                outcome.total_payable_discount_minor.saturating_add(disc);
            outcome.total_ex_tax_discount_minor =
                outcome.total_ex_tax_discount_minor.saturating_add(ex);
            outcome.line_deltas.push(LineDiscountDelta {
                line_id: w.input.line_id.clone(),
                seller_id: w.input.seller_id.clone(),
                promotion_id: p.id.clone(),
                payable_discount_minor: disc,
                ex_tax_discount_minor: ex,
                discounted_qty: qty,
                free_shipping_granted: false,
            });
        }
    }
    Ok(outcome)
}

fn unit_price_of(w: Option<&EvalWorkingLine<'_>>) -> i64 {
    match w {
        Some(line) if line.input.quantity > 0 => line.running_total_minor / line.input.quantity,
        _ => 0,
    }
}

fn compare_target_indices(
    working: &[EvalWorkingLine<'_>],
    a: usize,
    b: usize,
    sel: TargetSelection,
) -> std::cmp::Ordering {
    let pa = unit_price_of(working.get(a));
    let pb = unit_price_of(working.get(b));
    match sel {
        TargetSelection::CheapestFirst => pa.cmp(&pb).then_with(|| a.cmp(&b)),
        _ => pb.cmp(&pa).then_with(|| a.cmp(&b)),
    }
}

fn sort_slots(working: &[EvalWorkingLine<'_>], slots: &mut [(usize, i64)], sel: TargetSelection) {
    slots.sort_by(|&(idx_a, pa), &(idx_b, pb)| match sel {
        TargetSelection::CheapestFirst => pa.cmp(&pb).then_with(|| idx_a.cmp(&idx_b)),
        _ => {
            let _ = working;
            pb.cmp(&pa).then_with(|| idx_a.cmp(&idx_b))
        }
    });
}
