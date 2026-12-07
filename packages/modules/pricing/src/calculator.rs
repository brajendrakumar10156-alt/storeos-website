//! Core price evaluation engine: specificity/priority/exclusive precedence,
//! `Override` vs `Sale` `original_price`, independent tax inclusivity, cross-zone tax stripping,
//! EU Omnibus history annotation, HMAC quote sealing & RBAC redaction.

use crate::calculator_support::{
    build_original_price_output, collect_candidates, find_reference_base_minor,
    resolve_original_candidate, resolve_tax_preference,
};
use crate::inputs::PricingEvaluationContext;
use crate::models::{
    CalculatedPriceDto, CurrencyPricingRuleDto, HydratedPriceSetDto, PriceListDto, PriceListType,
    PricePreferenceDto, ResolvedPriceComponent, RulePrecedenceMode,
};
use crate::precision::{seal_calculated_price_hmac, strip_and_reapply_tax_inclusive};
use crate::rule_eval::{compare_candidates, is_exclusive_b2b, price_list_matches_context};
use std::collections::HashMap;
use storeos_currency::FxExchangeTable;
use storeos_kernel::types::{Actor, EngineError, PriceSetId, ShopId};
use storeos_mod_common::is_storefront_actor;

pub const DEFAULT_QUOTE_TTL_MS: i64 = 15 * 60 * 1000;

pub struct CalculationResources<'a> {
    pub shop_id: &'a ShopId,
    pub actor: &'a Actor,
    pub price_lists: &'a [PriceListDto],
    pub preferences: &'a [PricePreferenceDto],
    pub currency_rules: &'a [CurrencyPricingRuleDto],
    pub omnibus_min_map: &'a HashMap<PriceSetId, i64>,
    pub fx_table: Option<&'a FxExchangeTable>,
    pub quote_secret: Option<&'a [u8]>,
    pub now_ms: i64,
}

pub fn can_view_cost_and_margin(actor: &Actor) -> bool {
    if is_storefront_actor(actor) {
        return false;
    }
    match actor {
        Actor::PlatformAdmin { .. }
        | Actor::MerchantMember { is_owner: true, .. }
        | Actor::SecretApiKey { .. }
        | Actor::SystemJob { .. } => true,
        Actor::MerchantMember { permissions, .. } => permissions.iter().any(|p| {
            matches!(
                p.as_str(),
                "*" | "price:*" | "price:cost_read" | "price:write" | "price:update"
            )
        }),
        Actor::PublishableStorefront { .. }
        | Actor::WebhookVerifier { .. }
        | Actor::Rider { .. } => false,
    }
}

pub fn evaluate_price_sets(
    hydrated_sets: &[HydratedPriceSetDto],
    eval_ctx: &PricingEvaluationContext,
    res: &CalculationResources<'_>,
) -> Result<Vec<CalculatedPriceDto>, EngineError> {
    if eval_ctx.quantity < 1 || eval_ctx.quantity > 1_000_000 {
        return Err(EngineError::Validation {
            code: "INVALID_QUANTITY",
            message: "Evaluation quantity must lie in 1..=1000000".to_string(),
        });
    }
    let curr_rule = res
        .currency_rules
        .iter()
        .find(|r| r.currency_code == eval_ctx.currency_code && r.is_enabled);
    let active_lists: HashMap<&str, &PriceListDto> = res
        .price_lists
        .iter()
        .filter(|pl| price_list_matches_context(pl, eval_ctx, res.now_ms))
        .map(|pl| (pl.id.as_str(), pl))
        .collect();

    let mut results = Vec::new();
    for hydrated in hydrated_sets {
        if let Some(calc) =
            evaluate_single_price_set(hydrated, eval_ctx, &active_lists, res, curr_rule)?
        {
            results.push(calc);
        }
    }
    Ok(results)
}

fn evaluate_single_price_set(
    hydrated: &HydratedPriceSetDto,
    eval_ctx: &PricingEvaluationContext,
    active_lists: &HashMap<&str, &PriceListDto>,
    res: &CalculationResources<'_>,
    curr_rule: Option<&CurrencyPricingRuleDto>,
) -> Result<Option<CalculatedPriceDto>, EngineError> {
    let base_ref_minor =
        find_reference_base_minor(&hydrated.prices, eval_ctx.currency_code, eval_ctx);

    let (mut candidates, fx_converted) = collect_candidates(
        &hydrated.prices,
        eval_ctx,
        active_lists,
        base_ref_minor,
        res.fx_table,
        curr_rule,
        res.now_ms,
    )?;

    if candidates.is_empty() {
        return Ok(None);
    }

    if candidates.iter().any(is_exclusive_b2b)
        && matches!(eval_ctx.precedence_mode, RulePrecedenceMode::ExclusiveAgreement)
    {
        candidates.retain(is_exclusive_b2b);
    }

    candidates.sort_by(|a, b| compare_candidates(a, b, eval_ctx.precedence_mode));
    let Some(mut winner) = candidates.first().cloned() else {
        return Ok(None);
    };

    if is_exclusive_b2b(&winner) {
        candidates.retain(is_exclusive_b2b);
    }

    let orig_cand = resolve_original_candidate(&winner, &candidates);
    if matches!(
        winner.price_list.as_ref().map(|pl| pl.list_type),
        Some(PriceListType::Sale)
    ) && let Some(ref orig) = orig_cand
        && orig.resolved_unit_minor < winner.resolved_unit_minor
    {
        winner = orig.clone();
    }

    let (is_calc_tax_inc, calc_pref_tax_bps) =
        resolve_tax_preference(&winner, eval_ctx.currency_code, res.preferences);
    let orig_effective = orig_cand.as_ref().unwrap_or(&winner);
    let (is_orig_tax_inc, orig_pref_tax_bps) =
        resolve_tax_preference(orig_effective, eval_ctx.currency_code, res.preferences);

    let default_src_tax = eval_ctx.default_tax_bps.unwrap_or(calc_pref_tax_bps);
    let (final_unit_minor, pre_tax_unit_minor) = strip_and_reapply_tax_inclusive(
        winner.resolved_unit_minor,
        is_calc_tax_inc,
        default_src_tax,
        eval_ctx.active_tax_bps,
    )?;

    let (orig_unit_opt, orig_comp) = build_original_price_output(
        &winner,
        orig_cand.as_ref(),
        eval_ctx,
        is_orig_tax_inc,
        orig_pref_tax_bps,
    )?;

    let line_total_minor = final_unit_minor
        .checked_mul(eval_ctx.quantity)
        .ok_or(EngineError::MathOverflow)?;
    let savings_minor = orig_unit_opt
        .map(|orig| orig.saturating_sub(final_unit_minor).max(0))
        .unwrap_or(0)
        .checked_mul(eval_ctx.quantity)
        .ok_or(EngineError::MathOverflow)?;

    let show_cost = can_view_cost_and_margin(res.actor);
    let cost_minor = if show_cost {
        winner.resolved_cost_minor
    } else {
        None
    };
    let margin_minor = cost_minor.map(|c| pre_tax_unit_minor.saturating_sub(c));
    let seller_id = winner.price.seller_id.clone();

    let raw_calc_str = eval_ctx.currency_code.format_minor_amount(final_unit_minor)?;
    let raw_orig_str = match orig_unit_opt {
        Some(amt) => Some(eval_ctx.currency_code.format_minor_amount(amt)?),
        None => None,
    };

    let mut dto = CalculatedPriceDto {
        price_set_id: hydrated.price_set.id.clone(),
        variant_id: hydrated.price_set.variant_id.clone(),
        currency_code: eval_ctx.currency_code,
        quantity: eval_ctx.quantity,
        calculated_unit_minor: final_unit_minor,
        raw_calculated_amount_str: raw_calc_str.clone(),
        original_unit_minor: orig_unit_opt,
        raw_original_amount_str: raw_orig_str,
        pre_tax_unit_minor,
        line_total_minor,
        savings_minor,
        prior_30d_lowest_minor: res.omnibus_min_map.get(&hydrated.price_set.id).copied(),
        is_calculated_price_price_list: winner.price_list.is_some(),
        is_calculated_price_tax_inclusive: is_calc_tax_inc,
        is_original_price_price_list: orig_cand.as_ref().is_some_and(|o| o.price_list.is_some()),
        is_original_price_tax_inclusive: is_orig_tax_inc,
        fx_converted,
        cost_minor,
        margin_minor,
        seller_id,
        calculated_price: Some(ResolvedPriceComponent {
            price_id: if fx_converted { None } else { Some(winner.price.id.clone()) },
            price_list_id: winner.price.price_list_id.clone(),
            list_type: winner.price_list.as_ref().map(|pl| pl.list_type),
            amount_minor: final_unit_minor,
            raw_amount_str: raw_calc_str,
            is_tax_inclusive: is_calc_tax_inc,
            min_quantity: winner.price.min_quantity,
            max_quantity: winner.price.max_quantity,
        }),
        original_price: orig_comp,
        quote_hmac: None,
        quote_expires_at_ms: None,
    };

    if let Some(secret) = res.quote_secret {
        seal_calculated_price_hmac(
            secret,
            res.shop_id,
            &mut dto,
            res.now_ms.saturating_add(DEFAULT_QUOTE_TTL_MS),
        )?;
    }
    Ok(Some(dto))
}
