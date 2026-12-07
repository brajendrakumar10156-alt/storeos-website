//! Line-level AST target filtering, `EveryNth` slot picking, and `MIN_MARGIN_GUARD`
//! cap computation extracted cleanly from `engine_calc_helpers`.

use crate::engine_calc_fx_budget::{ResolvedFxParams, SpeculativeWorkspace};
use crate::engine_rules::EvalWorkingLine;
use crate::engine_rules_pred::eval_ast_node;
use crate::engine_slabs::largest_remainder_allocate;
use crate::models::{CalcKind, PromotionAppMethodRecord, PromotionRecord, AllocationKind};
use crate::models_inputs::PromotionEvalContext;
use crate::models_rules::{RuleAstNode, RulePredicate};
use rust_decimal::{Decimal, RoundingStrategy};
use storeos_kernel::types::{EngineError, Paise};

pub(crate) fn ast_has_line_predicates(ast: &RuleAstNode) -> bool {
    match ast {
        RuleAstNode::All { children }
        | RuleAstNode::Any { children }
        | RuleAstNode::Xor { children } => children.iter().any(ast_has_line_predicates),
        RuleAstNode::Not { child } => ast_has_line_predicates(child),
        RuleAstNode::MatchAllLineItems { predicate, .. } => ast_has_line_predicates(predicate),
        RuleAstNode::FilterGoods { .. } => true,
        RuleAstNode::Predicate(pred) => matches!(
            pred,
            RulePredicate::LineHasProduct { .. }
                | RulePredicate::LineHasVariant { .. }
                | RulePredicate::LineHasCategory { .. }
                | RulePredicate::LineHasCollection { .. }
                | RulePredicate::LineHasTag { .. }
                | RulePredicate::LineHasHsn { .. }
                | RulePredicate::LineHasSeller { .. }
        ),
    }
}

pub(crate) fn filter_lines_by_ast(
    ctx: &PromotionEvalContext,
    p: &PromotionRecord,
    running_subtotal_minor: i64,
    working: &[EvalWorkingLine<'_>],
    candidates: &[usize],
    ast: &RuleAstNode,
) -> Vec<usize> {
    let strict: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&i| eval_ast_node(ctx, Some(p), running_subtotal_minor, working, Some(i), ast))
        .collect();
    if !strict.is_empty() {
        return strict;
    }
    candidates
        .iter()
        .copied()
        .filter(|&i| match_line_union_fallback(ctx, p, running_subtotal_minor, working, i, ast))
        .collect()
}

fn match_line_union_fallback(
    ctx: &PromotionEvalContext,
    p: &PromotionRecord,
    running_subtotal_minor: i64,
    working: &[EvalWorkingLine<'_>],
    idx: usize,
    ast: &RuleAstNode,
) -> bool {
    match ast {
        RuleAstNode::All { children } => {
            let mut neg_ok = true;
            let mut has_pos_line = false;
            let mut pos_hit = false;
            for c in children {
                if matches!(c, RuleAstNode::Not { .. }) && ast_has_line_predicates(c) {
                    if !eval_ast_node(ctx, Some(p), running_subtotal_minor, working, Some(idx), c) {
                        neg_ok = false;
                        break;
                    }
                } else if ast_has_line_predicates(c) {
                    has_pos_line = true;
                    if match_line_union_fallback(ctx, p, running_subtotal_minor, working, idx, c) {
                        pos_hit = true;
                    }
                }
            }
            neg_ok && (!has_pos_line || pos_hit)
        }
        _ if ast_has_line_predicates(ast) => {
            eval_ast_node(ctx, Some(p), running_subtotal_minor, working, Some(idx), ast)
        }
        _ => true,
    }
}

pub(crate) fn compute_every_nth_allocations(
    am: &PromotionAppMethodRecord,
    fx: &ResolvedFxParams,
    ws: &SpeculativeWorkspace<'_>,
    indices: &[usize],
    weights: &[i64],
) -> Result<Vec<i64>, EngineError> {
    let step = usize::try_from(am.apply_every_nth.unwrap_or(2).max(1)).unwrap_or(2);
    let mut slots: Vec<(usize, i64)> = Vec::new();
    for (pos, &idx) in indices.iter().enumerate() {
        let q = ws.working.get(idx).map_or(0, |w| w.input.quantity.max(0));
        if q <= 0 {
            continue;
        }
        let u = weights.get(pos).copied().unwrap_or(0) / q;
        for _ in 0..q {
            slots.push((pos, u));
        }
    }
    let mut picked: Vec<(usize, i64)> = slots
        .into_iter()
        .enumerate()
        .filter(|(ord, _)| (ord + 1) % step == 0)
        .map(|(_, s)| s)
        .collect();
    if let Some(mq) = am.max_quantity
        && mq >= 0
    {
        picked.truncate(usize::try_from(mq).unwrap_or(usize::MAX));
    }
    let mut out = vec![0_i64; indices.len()];
    if picked.is_empty() {
        return Ok(out);
    }
    if am.calc_kind == CalcKind::Fixed && am.allocation != Some(AllocationKind::Each) {
        let p_weights: Vec<i64> = picked.iter().map(|s| s.1).collect();
        let allocs = largest_remainder_allocate(fx.value_minor.max(0), &p_weights)?;
        for ((pos, _), d) in picked.into_iter().zip(allocs) {
            if let Some(slot) = out.get_mut(pos) {
                *slot = slot.saturating_add(d);
            }
        }
    } else {
        for (pos, u) in picked {
            let d = match am.calc_kind {
                CalcKind::Fixed => fx.value_minor.max(0).min(u),
                CalcKind::FixedUnitPrice => u.saturating_sub(fx.value_minor.max(0)).max(0),
                _ => Paise(u).mul_bps_half_up(u32::from(am.rate_bps))?.0.min(u),
            };
            if let Some(slot) = out.get_mut(pos) {
                *slot = slot.saturating_add(d);
            }
        }
    }
    Ok(out)
}

pub(crate) fn max_disc_for_margin_guard(
    is_tax_inclusive: bool,
    am: &PromotionAppMethodRecord,
    fx: &ResolvedFxParams,
    w: &EvalWorkingLine<'_>,
) -> Result<i64, EngineError> {
    let floor_ex = match am.margin_kind.as_deref().map(str::to_ascii_uppercase).as_deref() {
        Some("MIN_MARGIN_BPS" | "PERCENT_BPS") => {
            let bps = u32::try_from(am.margin_value.clamp(0, 10_000)).unwrap_or(0);
            Paise(w.base_line_total_minor).mul_bps_half_up(bps)?.0
        }
        Some("MIN_TOTAL_MINOR") => {
            let scaled = Decimal::from(am.margin_value.max(0))
                .checked_mul(Decimal::from(fx.fx_rate_ppm))
                .and_then(|v| v.checked_div(Decimal::from(1_000_000_i64)))
                .ok_or(EngineError::MathOverflow)?
                .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
            i64::try_from(scaled).map_err(|_| EngineError::MathOverflow)?
        }
        _ => am.margin_value.max(0).saturating_mul(w.input.quantity.max(0)),
    };
    let max_ex = w.running_total_minor.saturating_sub(floor_ex).max(0);
    if !is_tax_inclusive || w.input.gst_rate_ppm <= 0 {
        return Ok(max_ex);
    }
    let inc = Decimal::from(max_ex)
        .checked_mul(Decimal::from(1_000_000_i64 + w.input.gst_rate_ppm))
        .and_then(|v| v.checked_div(Decimal::from(1_000_000_i64)))
        .ok_or(EngineError::MathOverflow)?
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    i64::try_from(inc).map_err(|_| EngineError::MathOverflow)
}

pub(crate) fn exclusive_beats_stack(
    strategy: crate::models::SelectionStrategy,
    winner_prio: i32,
    max_stack_prio: i32,
    excl_gain: i64,
    stack_gain: i64,
) -> bool {
    if stack_gain == 0 {
        return true;
    }
    match strategy {
        crate::models::SelectionStrategy::Priority => {
            winner_prio > max_stack_prio
                || (winner_prio == max_stack_prio && excl_gain > stack_gain)
        }
        crate::models::SelectionStrategy::BestCustomerValue => excl_gain > stack_gain,
    }
}
