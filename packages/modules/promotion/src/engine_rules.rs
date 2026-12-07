//! Core promotion eligibility orchestration: Quote/RFP blocks, schedules, V1 bitmask,
//! customer/seller scoping, flat rules + AST evaluation, and Shop-safe preview hints.

pub use crate::engine_rules_pred::{eval_ast_node, line_matches_filter};
use crate::engine_rules_pred::{any_overlap, cmp_numeric, contains_ci, wildcard_match};
use crate::models::{
    DocumentKind, PromoBitmask, PromoStatus, PromotionAggregate, PromotionRecord,
    PromotionRuleRecord, RuleMatchPolicy, RuleScope,
};
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput, PromotionPaymentInput};
use crate::models_rules::{
    MatchedRuleState, PreviewEligibilityHint, RuleAstNode, RuleEvalOutcome, RuleOp, RulePredicate,
};

#[derive(Clone, Debug)]
pub struct EvalWorkingLine<'a> {
    pub input: &'a PromotionLineInput,
    pub base_line_total_minor: i64,
    pub running_total_minor: i64,
    pub tax_inclusive_total_minor: i64,
    pub remaining_buy_qty: i64,
    pub remaining_target_qty: i64,
}

/// Evaluates full promotion eligibility without leaking secrets across storefront boundaries.
pub fn evaluate_promotion_eligibility(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    running_subtotal_minor: i64,
    working_lines: &[EvalWorkingLine<'_>],
) -> RuleEvalOutcome {
    let p = &agg.promotion;
    if p.status != PromoStatus::Active {
        return reject("Promotion is not ACTIVE", None);
    }
    if p.block_quotes_and_rfp
        && (ctx.disable_promotions || matches!(ctx.document_kind, DocumentKind::Quote | DocumentKind::Rfp))
    {
        return reject("Promotions are disabled for Quote/RFP documents", None);
    }
    if !is_within_schedule(p, ctx.eval_time_ms) {
        return reject("Outside active schedule window", None);
    }
    if !check_scope_filters(ctx, p) {
        return reject("Channel, country, staff, or customer group scope unmet", None);
    }
    if let Some(limit) = p.usage_limit
        && p.used_count.saturating_add(p.usage_claims_count) >= limit
    {
        return reject("Global promotion usage limit exhausted", None);
    }
    if let Some((msg, hint)) = check_customer_and_bitmask(ctx, p) {
        return reject(msg, hint);
    }

    let eligible_lines: Vec<&EvalWorkingLine<'_>> = working_lines
        .iter()
        .filter(|w| is_line_eligible_for_promo(p, w.input))
        .collect();
    if let Err(msg) = check_bitmask_eligible(ctx, p.bitmask) {
        return reject(msg, None);
    }
    if !eval_flat_rules(ctx, p, running_subtotal_minor, working_lines, &agg.rules, RuleScope::Rule) {
        return reject("Flat promotion rules unmet", None);
    }

    if let Some(ast) = &p.rule_ast
        && !eval_ast_node(ctx, Some(p), running_subtotal_minor, working_lines, None, ast)
    {
        let preview_hint = build_threshold_hint(p, running_subtotal_minor, working_lines, ast);
        return reject("Composable rule AST condition unmet", preview_hint);
    }

    let total_matched_qty = eligible_lines
        .iter()
        .fold(0_i64, |acc, w| acc.saturating_add(w.input.quantity));
    let total_matched_minor = eligible_lines
        .iter()
        .fold(0_i64, |acc, w| acc.saturating_add(w.running_total_minor));
    let eligible_line_ids = eligible_lines
        .iter()
        .map(|w| w.input.line_id.clone())
        .collect();

    RuleEvalOutcome {
        matched: true,
        state: MatchedRuleState {
            eligible_line_ids,
            total_matched_qty,
            total_matched_minor,
        },
        rejection_reason: None,
        preview_hint: None,
    }
}

pub fn check_bitmask_eligible(
    ctx: &PromotionEvalContext,
    bitmask: PromoBitmask,
) -> Result<(), &'static str> {
    if bitmask.contains(PromoBitmask::PREPAID_ONLY)
        && !ctx
            .payment
            .as_ref()
            .is_some_and(PromotionPaymentInput::is_server_verified_prepaid)
    {
        return Err("Valid only on server-verified prepaid instruments");
    }
    Ok(())
}

/// Checks whether a line can participate in discounts for `promo` (seller/B2B/sale exclusions).
pub fn is_line_eligible_for_promo(promo: &PromotionRecord, line: &PromotionLineInput) -> bool {
    if line.is_giftcard || !line.is_discountable {
        return false;
    }
    if promo.skip_on_b2b_negotiated && line.is_b2b_negotiated {
        return false;
    }
    if let Some(promo_seller) = &promo.seller_id
        && line.seller_id.as_deref() != Some(promo_seller.as_str())
    {
        return false;
    }
    let exclude_sale = promo.skip_on_sale_items
        || promo.bitmask.contains(PromoBitmask::EXCLUDE_SALE)
        || !promo.stack_with_catalog_promos
        || !line.catalog_stacks_with_cart;
    if exclude_sale
        && (line.has_materialized_catalog_discount
            || line.compare_at_unit_minor.is_some_and(|cmp| cmp > line.unit_price_minor))
    {
        return false;
    }
    true
}

/// Evaluates scoped legacy `promotion_rules` (`RULE`, `BUY_RULE`, `TARGET_RULE`) against a context.
pub fn eval_flat_rules(
    ctx: &PromotionEvalContext,
    promo: &PromotionRecord,
    running_subtotal_minor: i64,
    working_lines: &[EvalWorkingLine<'_>],
    rules: &[PromotionRuleRecord],
    scope: RuleScope,
) -> bool {
    let scoped: Vec<&PromotionRuleRecord> = rules.iter().filter(|r| r.scope == scope).collect();
    if scoped.is_empty() {
        return true;
    }
    scoped.iter().all(|rule| {
        eval_single_flat_rule(ctx, promo, running_subtotal_minor, working_lines, rule)
    })
}

fn eval_single_flat_rule(
    ctx: &PromotionEvalContext,
    _promo: &PromotionRecord,
    running_subtotal_minor: i64,
    working_lines: &[EvalWorkingLine<'_>],
    rule: &PromotionRuleRecord,
) -> bool {
    let attr = rule.attribute.trim().to_ascii_lowercase();
    let op = rule.operator.parse::<RuleOp>().unwrap_or(RuleOp::In);
    let raw_hit = match attr.as_str() {
        "customer_group" | "customer_group_id" | "customer.groups.id" => {
            any_overlap(&rule.values, &ctx.customer_group_ids)
        }
        "customer_id" => ctx
            .customer_id
            .as_ref()
            .is_some_and(|c| contains_ci(&rule.values, c.as_str())),
        "sales_channel" | "sales_channel_id" => ctx
            .sales_channel_id
            .as_deref()
            .is_some_and(|s| contains_ci(&rule.values, s)),
        "country_code" | "shipping_address.country_code" | "region.countries.iso_2" => ctx
            .country_code
            .as_deref()
            .is_some_and(|c| contains_ci(&rule.values, c)),
        "province_code" | "shipping_address.province_code" => ctx
            .province_code
            .as_deref()
            .is_some_and(|p| contains_ci(&rule.values, p)),
        "postal_prefix" | "shipping_address.postal_code" => ctx
            .postal_code
            .as_deref()
            .is_some_and(|pc| rule.values.iter().any(|pref| pc.starts_with(pref))),
        "currency_code" => contains_ci(&rule.values, ctx.currency_code.as_str()),
        "product_id" | "items.product_id" => working_lines
            .iter()
            .any(|w| contains_ci(&rule.values, &w.input.product_id)),
        "variant_id" | "items.variant_id" => working_lines
            .iter()
            .any(|w| contains_ci(&rule.values, &w.input.variant_id)),
        "category_id" | "items.product.categories.id" => working_lines
            .iter()
            .any(|w| any_overlap(&rule.values, &w.input.category_ids)),
        "collection_id" | "items.product.collection_id" => working_lines
            .iter()
            .any(|w| any_overlap(&rule.values, &w.input.collection_ids)),
        "tag_id" | "items.product.tags.id" => working_lines
            .iter()
            .any(|w| any_overlap(&rule.values, &w.input.tag_ids)),
        "hsn_code" => working_lines
            .iter()
            .any(|w| w.input.hsn_code.as_deref().is_some_and(|h| contains_ci(&rule.values, h))),
        "seller_id" => working_lines
            .iter()
            .any(|w| w.input.seller_id.as_deref().is_some_and(|s| contains_ci(&rule.values, s))),
        "visit_path" => ctx
            .visit_path
            .as_deref()
            .is_some_and(|v| rule.values.iter().any(|p| wildcard_match(p, v))),
        "min_subtotal" => {
            let nums: Vec<i64> = rule.values.iter().filter_map(|v| v.parse().ok()).collect();
            cmp_numeric(running_subtotal_minor, op, &nums)
        }
        _ => false,
    };
    match rule.match_policy {
        RuleMatchPolicy::None => !raw_hit,
        RuleMatchPolicy::All | RuleMatchPolicy::Any => {
            if op == RuleOp::Nin || op == RuleOp::Ne {
                !raw_hit
            } else {
                raw_hit
            }
        }
    }
}

pub fn is_within_schedule(p: &PromotionRecord, now_ms: i64) -> bool {
    if p.starts_at_ms.is_some_and(|s| now_ms < s) || p.ends_at_ms.is_some_and(|e| now_ms >= e) {
        return false;
    }
    if p.schedules.is_empty() {
        return true;
    }
    p.schedules
        .iter()
        .any(|w| now_ms >= w.starts_at_ms && now_ms < w.ends_at_ms)
}

fn check_scope_filters(ctx: &PromotionEvalContext, p: &PromotionRecord) -> bool {
    if p.only_for_staff && !ctx.is_staff {
        return false;
    }
    if !p.channel_ids.is_empty()
        && !ctx
            .sales_channel_id
            .as_deref()
            .is_some_and(|ch| contains_ci(&p.channel_ids, ch))
    {
        return false;
    }
    if !p.country_codes.is_empty()
        && !ctx
            .country_code
            .as_deref()
            .is_some_and(|c| contains_ci(&p.country_codes, c))
    {
        return false;
    }
    if !p.customer_ids.is_empty()
        && !ctx
            .customer_id
            .as_ref()
            .is_some_and(|cid| p.customer_ids.contains(cid))
    {
        return false;
    }
    if !p.customer_group_ids.is_empty() && !any_overlap(&p.customer_group_ids, &ctx.customer_group_ids) {
        return false;
    }
    true
}

fn check_customer_and_bitmask(
    ctx: &PromotionEvalContext,
    p: &PromotionRecord,
) -> Option<(&'static str, Option<PreviewEligibilityHint>)> {
    let needs_identity =
        p.bitmask.contains(PromoBitmask::FIRST_ORDER) || p.per_customer_limit.is_some();
    let has_identity = ctx.customer_id.is_some() || ctx.customer_identity_hmac.is_some();
    if needs_identity && !has_identity {
        return Some((
            "Customer identity required for first-order or per-customer limit",
            Some(PreviewEligibilityHint {
                promotion_id: p.id.as_str().to_string(),
                code: p.code.clone(),
                is_automatic: p.is_automatic,
                hint_code: "REQUIRES_CUSTOMER_IDENTITY".to_string(),
                min_spent_gap_minor: None,
                min_qty_gap: None,
                requires_customer_identity: true,
                message: "Sign in or enter email/phone at checkout to verify eligibility"
                    .to_string(),
            }),
        ));
    }
    if p.bitmask.contains(PromoBitmask::FIRST_ORDER) && ctx.completed_orders_count > 0 {
        return Some(("Valid only on customer's first order", None));
    }
    None
}

fn build_threshold_hint(
    p: &PromotionRecord,
    running_subtotal_minor: i64,
    working_lines: &[EvalWorkingLine<'_>],
    ast: &RuleAstNode,
) -> Option<PreviewEligibilityHint> {
    match ast {
        RuleAstNode::Predicate(RulePredicate::CartSubtotal {
            op: RuleOp::Gte | RuleOp::Gt,
            values,
        }) => {
            let min = values.first().copied()?;
            if min > running_subtotal_minor {
                return Some(PreviewEligibilityHint {
                    promotion_id: p.id.as_str().to_string(),
                    code: p.code.clone(),
                    is_automatic: p.is_automatic,
                    hint_code: "MIN_SPEND_UNMET".to_string(),
                    min_spent_gap_minor: Some(min - running_subtotal_minor),
                    min_qty_gap: None,
                    requires_customer_identity: false,
                    message: format!("Add more items to reach minimum subtotal ({min} minor)"),
                });
            }
            None
        }
        RuleAstNode::Predicate(RulePredicate::CartQuantity {
            op: RuleOp::Gte | RuleOp::Gt,
            values,
        }) => {
            let min_q = values.first().copied()?;
            let cur_q = working_lines.iter().fold(0_i64, |a, w| a.saturating_add(w.input.quantity));
            if min_q > cur_q {
                return Some(PreviewEligibilityHint {
                    promotion_id: p.id.as_str().to_string(),
                    code: p.code.clone(),
                    is_automatic: p.is_automatic,
                    hint_code: "MIN_QTY_UNMET".to_string(),
                    min_spent_gap_minor: None,
                    min_qty_gap: Some(min_q - cur_q),
                    requires_customer_identity: false,
                    message: format!("Add {} more item(s) to qualify", min_q - cur_q),
                });
            }
            None
        }
        RuleAstNode::All { children } => children
            .iter()
            .find_map(|c| build_threshold_hint(p, running_subtotal_minor, working_lines, c)),
        _ => None,
    }
}

fn reject(reason: &str, preview_hint: Option<PreviewEligibilityHint>) -> RuleEvalOutcome {
    RuleEvalOutcome {
        matched: false,
        state: MatchedRuleState::default(),
        rejection_reason: Some(reason.to_string()),
        preview_hint,
    }
}
