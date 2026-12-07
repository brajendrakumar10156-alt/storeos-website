//! Deterministic price-rule and price-list rule matcher supporting `EQ/GT/GTE/LT/LTE/IN`,
//! B2B `InheritanceStopLevel`, multi-seller `offer_id` isolation, and tiered rank ordering.

use crate::inputs::PricingEvaluationContext;
use crate::models::{
    InheritanceStopLevel, PriceDto, PriceListDto, PriceListStatus, PriceListType,
    PriceRuleOperator, RulePrecedenceMode,
};
use rust_decimal::Decimal;
use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub struct CandidateEvaluation {
    pub price: PriceDto,
    pub price_list: Option<PriceListDto>,
    pub combined_rules_count: i64,
    pub effective_priority: i64,
    pub resolved_unit_minor: i64,
    pub resolved_cost_minor: Option<i64>,
    pub has_finite_tier_cap: bool,
    pub tier_span: i64,
}

/// Checks if a `PriceListDto` is active at `now_ms`, allowed under `product_ids`, matches
/// `InheritanceStopLevel`, and satisfies all attached `PriceListRuleDto` requirements.
pub fn price_list_matches_context(
    list: &PriceListDto,
    ctx: &PricingEvaluationContext,
    now_ms: i64,
) -> bool {
    if list.status != PriceListStatus::Active {
        return false;
    }
    if let Some(start) = list.starts_at_ms
        && now_ms < start
    {
        return false;
    }
    if let Some(end) = list.ends_at_ms
        && now_ms > end
    {
        return false;
    }
    if !list.product_ids.is_empty() {
        let Some(ref req_prod) = ctx.product_id else {
            return false;
        };
        if !list.product_ids.contains(req_prod) {
            return false;
        }
    }
    if !matches_inheritance_stop(list, ctx) {
        return false;
    }
    list.rules
        .iter()
        .all(|rule| context_matches_any_value(&rule.attribute, &rule.values, ctx))
}

/// Checks whether a `PriceDto` matches quantity bounds and all row-level `PriceRuleDto`s.
pub fn price_row_matches_context(price: &PriceDto, ctx: &PricingEvaluationContext) -> bool {
    if ctx.quantity < price.min_quantity {
        return false;
    }
    if let Some(max_q) = price.max_quantity
        && ctx.quantity > max_q
    {
        return false;
    }
    for rule in &price.rules {
        if !evaluate_single_price_rule(&rule.attribute, rule.operator, &rule.value, ctx) {
            return false;
        }
    }
    true
}

/// Orders winning candidates under `HighestSpecificity`, `PriorityFirst`, or `ExclusiveAgreement`.
pub fn compare_candidates(
    a: &CandidateEvaluation,
    b: &CandidateEvaluation,
    mode: RulePrecedenceMode,
) -> Ordering {
    let a_is_exclusive = is_exclusive_b2b(a);
    let b_is_exclusive = is_exclusive_b2b(b);
    if matches!(mode, RulePrecedenceMode::ExclusiveAgreement) {
        match b_is_exclusive.cmp(&a_is_exclusive) {
            Ordering::Equal => {}
            ord => return ord,
        }
    }

    if matches!(mode, RulePrecedenceMode::PriorityFirst) {
        return b
            .effective_priority
            .cmp(&a.effective_priority)
            .then_with(|| {
                b.price_list
                    .is_some()
                    .cmp(&a.price_list.is_some())
            })
            .then_with(|| b.combined_rules_count.cmp(&a.combined_rules_count))
            .then_with(|| compare_tier_tightness(a, b))
            .then_with(|| a.resolved_unit_minor.cmp(&b.resolved_unit_minor));
    }

    // `HighestSpecificity` (also tie-breaker after Exclusive check):
    // 1. PriceList row ahead of base row
    // 2. Higher combined `rules_count` (list rules + row rules)
    // 3. Narrower finite quantity tier span / higher `min_quantity`
    // 4. Higher explicit priority when tied on rule counts
    // 5. Lowest resolved unit price
    b.price_list
        .is_some()
        .cmp(&a.price_list.is_some())
        .then_with(|| b.combined_rules_count.cmp(&a.combined_rules_count))
        .then_with(|| compare_tier_tightness(a, b))
        .then_with(|| b.effective_priority.cmp(&a.effective_priority))
        .then_with(|| a.resolved_unit_minor.cmp(&b.resolved_unit_minor))
}

pub fn is_exclusive_b2b(cand: &CandidateEvaluation) -> bool {
    cand.price_list.as_ref().is_some_and(|pl| {
        matches!(pl.list_type, PriceListType::B2bAgreement) && !pl.merge_allowed
    })
}

fn compare_tier_tightness(a: &CandidateEvaluation, b: &CandidateEvaluation) -> Ordering {
    // Prefer rows matching higher `min_quantity`, then finite capped spans ahead of open-ended tiers,
    // then narrower tier span.
    b.price
        .min_quantity
        .cmp(&a.price.min_quantity)
        .then_with(|| b.has_finite_tier_cap.cmp(&a.has_finite_tier_cap))
        .then_with(|| a.tier_span.cmp(&b.tier_span))
}

fn matches_inheritance_stop(list: &PriceListDto, ctx: &PricingEvaluationContext) -> bool {
    match ctx.inheritance_stop {
        InheritanceStopLevel::AllowFallback => true,
        InheritanceStopLevel::CurrentCompanyOnly => list
            .rules
            .iter()
            .any(|r| r.attribute == "company_id" && context_matches_any_value("company_id", &r.values, ctx)),
        InheritanceStopLevel::CurrentGroupOnly => list.rules.iter().any(|r| {
            matches!(r.attribute.as_str(), "customer_group_id" | "customer_group_ids")
                && context_matches_any_value(&r.attribute, &r.values, ctx)
        }),
        InheritanceStopLevel::CurrentRegionOnly => list
            .rules
            .iter()
            .any(|r| r.attribute == "region_id" && context_matches_any_value("region_id", &r.values, ctx)),
    }
}

fn context_matches_any_value(
    attribute: &str,
    allowed_values: &[String],
    ctx: &PricingEvaluationContext,
) -> bool {
    let candidates = extract_context_values(attribute, ctx);
    if candidates.is_empty() {
        return false;
    }
    allowed_values.iter().any(|allowed| {
        let trimmed = allowed.trim();
        candidates.iter().any(|c| c.eq_ignore_ascii_case(trimmed))
    })
}

fn evaluate_single_price_rule(
    attribute: &str,
    operator: PriceRuleOperator,
    target_val: &str,
    ctx: &PricingEvaluationContext,
) -> bool {
    if attribute == "currency_code" {
        return evaluate_operator(ctx.currency_code.as_str(), operator, target_val);
    }
    let candidates = extract_context_values(attribute, ctx);
    if candidates.is_empty() {
        return false;
    }
    candidates
        .iter()
        .any(|actual| evaluate_operator(actual, operator, target_val))
}

fn evaluate_operator(actual: &str, operator: PriceRuleOperator, expected: &str) -> bool {
    match operator {
        PriceRuleOperator::Eq => actual.trim().eq_ignore_ascii_case(expected.trim()),
        PriceRuleOperator::In => expected
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .any(|item| item.eq_ignore_ascii_case(actual.trim())),
        PriceRuleOperator::Gt
        | PriceRuleOperator::Gte
        | PriceRuleOperator::Lt
        | PriceRuleOperator::Lte => {
            let Ok(lhs) = Decimal::from_str_exact(actual.trim()) else {
                return false;
            };
            let Ok(rhs) = Decimal::from_str_exact(expected.trim()) else {
                return false;
            };
            match operator {
                PriceRuleOperator::Gt => lhs > rhs,
                PriceRuleOperator::Gte => lhs >= rhs,
                PriceRuleOperator::Lt => lhs < rhs,
                PriceRuleOperator::Lte => lhs <= rhs,
                _ => false,
            }
        }
    }
}

fn extract_context_values(attribute: &str, ctx: &PricingEvaluationContext) -> Vec<String> {
    match attribute {
        "currency_code" => vec![ctx.currency_code.as_str().to_string()],
        "quantity" => vec![ctx.quantity.to_string()],
        "region_id" => ctx
            .region_id
            .as_ref()
            .map(|id| vec![id.as_str().to_string()])
            .unwrap_or_default(),
        "country_code" => ctx
            .country_code
            .as_ref()
            .map(|c| vec![c.trim().to_ascii_uppercase()])
            .unwrap_or_default(),
        "customer_id" => ctx
            .customer_id
            .as_ref()
            .map(|id| vec![id.as_str().to_string()])
            .unwrap_or_default(),
        "customer_group_id" | "customer_group_ids" => ctx.customer_group_ids.clone(),
        "company_id" => ctx
            .company_id
            .as_ref()
            .map(|id| vec![id.as_str().to_string()])
            .unwrap_or_default(),
        "sales_channel_id" => ctx
            .sales_channel_id
            .as_ref()
            .map(|id| vec![id.as_str().to_string()])
            .unwrap_or_default(),
        "offer_id" => ctx.offer_id.iter().cloned().collect(),
        "product_id" => ctx
            .product_id
            .as_ref()
            .map(|id| vec![id.as_str().to_string()])
            .unwrap_or_default(),
        other => {
            let clean = other.strip_prefix("attr.").unwrap_or(other);
            match ctx.custom_attributes.get(clean) {
                Some(serde_json::Value::String(s)) => vec![s.clone()],
                Some(serde_json::Value::Number(n)) => vec![n.to_string()],
                Some(serde_json::Value::Bool(b)) => vec![b.to_string()],
                Some(serde_json::Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| match v {
                        serde_json::Value::String(s) => Some(s.clone()),
                        serde_json::Value::Number(n) => Some(n.to_string()),
                        serde_json::Value::Bool(b) => Some(b.to_string()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        }
    }
}
