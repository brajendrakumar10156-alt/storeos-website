//! Bridge between persisted `store_strategy_rules` and `storeos_kernel::extensions::StrategyRuleSet`
//! evaluated strictly against post-promo checkout net subtotal.

use crate::engine_rules::{eval_ast_node, EvalWorkingLine};
use crate::models::StoreStrategyRuleRecord;
use crate::models_inputs::PromotionEvalContext;
use storeos_kernel::extensions::{
    CartSnapshot, CourierRateView, DeclarativeStrategyRule, ExtensionRegistry,
    PaymentOptionView, ValidationIssue,
};
use storeos_kernel::types::{Paise, RequestContext};

/// Applies active checkout validation, COD/payment customization, and delivery customization rules
/// using post-promotion net cart subtotal (`cart_post_promo_subtotal`).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_post_promo_strategy_rules(
    req_ctx: &RequestContext,
    eval_ctx: &PromotionEvalContext,
    cart_post_promo_subtotal: i64,
    base_cart: &CartSnapshot,
    working_lines: &[EvalWorkingLine<'_>],
    db_rules: &[StoreStrategyRuleRecord],
    payment_opts: &mut Vec<PaymentOptionView>,
    rates: &mut Vec<CourierRateView>,
) -> Vec<ValidationIssue> {
    let net_subtotal = cart_post_promo_subtotal.max(0);
    let mut active_rules: Vec<DeclarativeStrategyRule> = Vec::with_capacity(db_rules.len());
    for rec in db_rules {
        if !rec.is_active {
            continue;
        }
        if let Some(ext_ast) = &rec.extended_ast
            && !eval_ast_node(eval_ctx, None, net_subtotal, working_lines, None, ext_ast)
        {
            continue;
        }
        active_rules.push(DeclarativeStrategyRule {
            id: rec.id.as_str().to_string(),
            name: rec.name.clone(),
            kind: rec.rule_kind,
            priority: rec.priority,
            enabled: rec.is_active,
            match_mode: rec.match_mode,
            conditions: rec.conditions.clone(),
            action: rec.action.clone(),
        });
    }

    let reg = ExtensionRegistry::from_strategy_rules(active_rules);
    let mut updated_snap = base_cart.clone();
    updated_snap.subtotal = Paise(net_subtotal);

    let issues = reg.validate_cart(req_ctx, &updated_snap);
    reg.customize_payments(req_ctx, &updated_snap, eval_ctx.rto_risk_score, payment_opts);
    reg.customize_delivery(req_ctx, &updated_snap, rates);
    issues
}
