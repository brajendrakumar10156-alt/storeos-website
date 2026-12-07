//! Candidate collection, FX conversion + charm fallback, margin/discount clamping,
//! and independent tax preference resolution helpers for `calculator.rs`.

use crate::inputs::PricingEvaluationContext;
use crate::models::{
    CurrencyPricingRuleDto, FormulaMode, PriceDto, PriceListDto, PriceListType,
    PricePreferenceDto, ResolvedPriceComponent,
};
use crate::precision::{
    apply_charm_ending_universal, apply_formula_pipeline, mul_bps_factor_rounded,
    strip_and_reapply_tax_inclusive,
};
use crate::rule_eval::{price_row_matches_context, CandidateEvaluation};
use std::collections::HashMap;
use storeos_currency::FxExchangeTable;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub(crate) fn find_reference_base_minor(
    prices: &[PriceDto],
    target_currency: CurrencyCode,
    eval_ctx: &PricingEvaluationContext,
) -> Option<i64> {
    prices
        .iter()
        .filter(|p| {
            p.price_list_id.is_none()
                && p.currency_code == target_currency
                && p.formula_mode == FormulaMode::Fixed
                && price_row_matches_context(p, eval_ctx)
        })
        .min_by_key(|p| p.amount_minor)
        .map(|p| p.amount_minor)
}

pub(crate) fn collect_candidates(
    prices: &[PriceDto],
    eval_ctx: &PricingEvaluationContext,
    active_lists: &HashMap<&str, &PriceListDto>,
    base_ref_minor: Option<i64>,
    fx_table: Option<&FxExchangeTable>,
    curr_rule: Option<&CurrencyPricingRuleDto>,
    now_ms: i64,
) -> Result<(Vec<CandidateEvaluation>, bool), EngineError> {
    let mut direct = Vec::new();
    for p in prices {
        if p.currency_code != eval_ctx.currency_code {
            continue;
        }
        let Some(matched_list) = resolve_active_list_for_price(p, active_lists) else {
            continue;
        };
        if !price_row_matches_context(p, eval_ctx) {
            continue;
        }
        let raw_unit = compute_row_formula_unit(p, base_ref_minor)?;
        let guarded = enforce_candidate_guardrails(p, raw_unit, base_ref_minor, eval_ctx)?;
        direct.push(build_candidate(p.clone(), matched_list, guarded, p.cost_minor));
    }
    if !direct.is_empty() {
        return Ok((direct, false));
    }

    let Some(table) = fx_table else {
        return Ok((Vec::new(), false));
    };

    let mut fx_candidates = Vec::new();
    for p in prices {
        let Some(matched_list) = resolve_active_list_for_price(p, active_lists) else {
            continue;
        };
        let mut src_ctx = eval_ctx.clone();
        src_ctx.currency_code = p.currency_code;
        if !price_row_matches_context(p, &src_ctx) {
            continue;
        }
        let src_base = find_reference_base_minor(prices, p.currency_code, &src_ctx);
        let src_raw = compute_row_formula_unit(p, src_base)?;
        let src_unit = enforce_candidate_guardrails(p, src_raw, src_base, eval_ctx)?;
        let converted = table
            .convert_minor(p.currency_code, eval_ctx.currency_code, src_unit, now_ms)?
            .rounded_minor;
        let with_fx_margin = match curr_rule {
            Some(rule) if rule.fx_margin_bps != 0 => {
                mul_bps_factor_rounded(converted, 10_000 + rule.fx_margin_bps)?
            }
            _ => converted,
        };
        let charmed =
            apply_charm_ending_universal(with_fx_margin, eval_ctx.currency_code, curr_rule)?;
        let converted_cost = convert_opt_minor(table, p.currency_code, eval_ctx.currency_code, p.cost_minor, now_ms)?;
        let converted_min_m = convert_opt_minor(table, p.currency_code, eval_ctx.currency_code, p.min_margin_minor, now_ms)?;
        let final_unit = if let (Some(cost), Some(min_m)) = (converted_cost, converted_min_m) {
            let floor = cost.saturating_add(min_m);
            if charmed < floor && eval_ctx.enforce_below_cost_guard {
                return Err(EngineError::Validation {
                    code: "PRICE_BELOW_COST_FLOOR",
                    message: format!("FX unit {charmed} breaches converted floor {floor}"),
                });
            }
            charmed.max(floor)
        } else {
            charmed
        };
        fx_candidates.push(build_candidate(p.clone(), matched_list, final_unit, converted_cost));
    }
    let has_fx = !fx_candidates.is_empty();
    Ok((fx_candidates, has_fx))
}

fn resolve_active_list_for_price<'a>(
    price: &PriceDto,
    active_lists: &HashMap<&'a str, &'a PriceListDto>,
) -> Option<Option<PriceListDto>> {
    match &price.price_list_id {
        None => Some(None),
        Some(list_id) => active_lists.get(list_id.as_str()).map(|pl| Some((*pl).clone())),
    }
}

fn compute_row_formula_unit(
    price: &PriceDto,
    base_ref_minor: Option<i64>,
) -> Result<i64, EngineError> {
    let ref_minor = base_ref_minor.or(price.compare_at_minor);
    apply_formula_pipeline(
        price.amount_minor,
        ref_minor,
        price.cost_minor,
        price.formula_mode,
        price.formula_bps,
        price.formula_round_multiple,
        price.formula_surcharge_minor,
    )
}

fn build_candidate(
    price: PriceDto,
    price_list: Option<PriceListDto>,
    resolved_unit_minor: i64,
    resolved_cost_minor: Option<i64>,
) -> CandidateEvaluation {
    let list_rules = price_list.as_ref().map_or(0, |pl| pl.rules_count);
    let row_priority = price.rules.iter().map(|r| r.priority).max().unwrap_or(0);
    let list_priority = price_list.as_ref().map_or(0, |pl| pl.precedence_priority);
    let has_finite_tier_cap = price.max_quantity.is_some();
    let tier_span = price
        .max_quantity
        .map_or(i64::MAX, |max_q| max_q.saturating_sub(price.min_quantity));

    CandidateEvaluation {
        combined_rules_count: price.rules_count.saturating_add(list_rules),
        effective_priority: list_priority.saturating_add(row_priority),
        price,
        price_list,
        resolved_unit_minor,
        resolved_cost_minor,
        has_finite_tier_cap,
        tier_span,
    }
}

fn convert_opt_minor(
    table: &FxExchangeTable,
    from: CurrencyCode,
    to: CurrencyCode,
    opt: Option<i64>,
    now_ms: i64,
) -> Result<Option<i64>, EngineError> {
    opt.map(|val| {
        table
            .convert_minor(from, to, val, now_ms)
            .map(|o| o.rounded_minor)
    })
    .transpose()
}

pub(crate) fn enforce_candidate_guardrails(
    price: &PriceDto,
    mut unit_minor: i64,
    base_ref_minor: Option<i64>,
    eval_ctx: &PricingEvaluationContext,
) -> Result<i64, EngineError> {
    if let Some(cost) = price.cost_minor {
        let min_allowed = cost.saturating_add(price.min_margin_minor.unwrap_or(0));
        if unit_minor < min_allowed {
            if eval_ctx.enforce_below_cost_guard {
                return Err(EngineError::Validation {
                    code: "PRICE_BELOW_COST_FLOOR",
                    message: format!(
                        "Calculated unit {unit_minor} breaches minimum margin floor {min_allowed}"
                    ),
                });
            }
            unit_minor = min_allowed;
        }
        if let Some(max_m) = price.max_margin_minor {
            let max_allowed = cost.saturating_add(max_m);
            if unit_minor > max_allowed {
                unit_minor = max_allowed;
            }
        }
    }

    if let (Some(max_disc), Some(ref_amt)) = (price.max_discount_bps, base_ref_minor)
        && ref_amt > 0
    {
        let min_after_disc = mul_bps_factor_rounded(ref_amt, 10_000 - max_disc)?;
        if unit_minor < min_after_disc {
            if eval_ctx.enforce_max_discount_guard {
                return Err(EngineError::Validation {
                    code: "MAX_DISCOUNT_EXCEEDED",
                    message: format!(
                        "Calculated unit {unit_minor} exceeds max_discount_bps={max_disc} below floor {min_after_disc}"
                    ),
                });
            }
            unit_minor = min_after_disc;
        }
    }
    Ok(unit_minor)
}

pub(crate) fn resolve_original_candidate(
    winner: &CandidateEvaluation,
    candidates: &[CandidateEvaluation],
) -> Option<CandidateEvaluation> {
    if matches!(
        winner.price_list.as_ref().map(|pl| pl.list_type),
        Some(PriceListType::Override | PriceListType::B2bAgreement)
    ) {
        return Some(winner.clone());
    }
    candidates
        .iter()
        .find(|c| c.price_list.is_none())
        .cloned()
}

pub(crate) fn resolve_tax_preference(
    cand: &CandidateEvaluation,
    currency: CurrencyCode,
    prefs: &[PricePreferenceDto],
) -> (bool, i64) {
    let region_val = cand
        .price
        .rules
        .iter()
        .find(|r| r.attribute == "region_id")
        .map(|r| r.value.as_str())
        .or_else(|| {
            cand.price_list
                .as_ref()
                .and_then(|pl| pl.rules.iter().find(|r| r.attribute == "region_id"))
                .and_then(|r| r.values.first().map(String::as_str))
        });

    if let Some(reg_id) = region_val
        && let Some(pref) = prefs
            .iter()
            .find(|p| p.attribute == "region_id" && p.value.as_deref() == Some(reg_id))
    {
        return (pref.is_tax_inclusive, pref.default_tax_bps);
    }
    if let Some(pref) = prefs
        .iter()
        .find(|p| p.attribute == "currency_code" && p.value.as_deref() == Some(currency.as_str()))
    {
        return (pref.is_tax_inclusive, pref.default_tax_bps);
    }
    (false, 0)
}

pub(crate) fn build_original_price_output(
    winner: &CandidateEvaluation,
    orig_cand: Option<&CandidateEvaluation>,
    eval_ctx: &PricingEvaluationContext,
    is_orig_tax_inc: bool,
    orig_pref_tax_bps: i64,
) -> Result<(Option<i64>, Option<ResolvedPriceComponent>), EngineError> {
    if let Some(orig) = orig_cand {
        let default_src_tax = eval_ctx.default_tax_bps.unwrap_or(orig_pref_tax_bps);
        let (final_orig, _) = strip_and_reapply_tax_inclusive(
            orig.resolved_unit_minor,
            is_orig_tax_inc,
            default_src_tax,
            eval_ctx.active_tax_bps,
        )?;
        let raw = eval_ctx.currency_code.format_minor_amount(final_orig)?;
        return Ok((
            Some(final_orig),
            Some(ResolvedPriceComponent {
                price_id: Some(orig.price.id.clone()),
                price_list_id: orig.price.price_list_id.clone(),
                list_type: orig.price_list.as_ref().map(|pl| pl.list_type),
                amount_minor: final_orig,
                raw_amount_str: raw,
                is_tax_inclusive: is_orig_tax_inc,
                min_quantity: orig.price.min_quantity,
                max_quantity: orig.price.max_quantity,
            }),
        ));
    }

    if let Some(cmp) = winner.price.compare_at_minor {
        let raw = eval_ctx.currency_code.format_minor_amount(cmp)?;
        return Ok((
            Some(cmp),
            Some(ResolvedPriceComponent {
                price_id: None,
                price_list_id: None,
                list_type: None,
                amount_minor: cmp,
                raw_amount_str: raw,
                is_tax_inclusive: false,
                min_quantity: 1,
                max_quantity: None,
            }),
        ));
    }
    Ok((None, None))
}
