//! Pure Zero-Float `i128` Loyalty Earn, BPS Multipliers, Rule Stacking,
//! Debt Settlement, Tier Evaluation & Checkout Quote Math (`storeos-loyalty`).

use crate::errors::val_err;
use crate::inputs::AwardOrderLoyaltyPointsInput;
use crate::models::{
    LoyaltyProgramDto, LoyaltyRuleDto, LoyaltyRuleKind, LoyaltyTierDto,
};
use crate::models_ops::LoyaltyCheckoutQuoteDto;
use storeos_kernel::types::{EngineError, Paise};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComputedOrderEarn {
    pub trigger_deferred: bool,
    pub eligible_spend_minor: i64,
    pub base_points: i64,
    pub tier_adjusted_points: i64,
    pub rule_bonus_points: i64,
    pub total_earned_points: i64,
    pub matched_rule_ids: Vec<String>,
}

pub fn check_order_earn_trigger(program: &LoyaltyProgramDto, inp: &AwardOrderLoyaltyPointsInput) -> bool {
    let required = if inp.is_cod {
        program.earn_trigger_cod
    } else {
        program.earn_trigger_prepaid
    };
    inp.trigger == required
}

pub fn compute_eligible_spend_minor(
    program: &LoyaltyProgramDto,
    inp: &AwardOrderLoyaltyPointsInput,
) -> Result<i64, EngineError> {
    for &amt in &[
        inp.items_gross_minor,
        inp.discount_minor,
        inp.tax_minor,
        inp.shipping_minor,
        inp.giftcard_purchase_minor,
        inp.credit_tender_paid_minor,
    ] {
        if amt < 0 {
            return Err(val_err(
                "NEGATIVE_LOYALTY_ORDER_AMOUNT",
                "Order spend/exclusion amounts cannot be negative",
            ));
        }
        Paise(amt).validate_d1_safe()?;
    }

    let net_items = inp.items_gross_minor.saturating_sub(inp.discount_minor).max(0);
    let mut excluded: i64 = 0;
    if program.exclude_tax {
        excluded = excluded.saturating_add(inp.tax_minor);
    }
    if program.exclude_shipping {
        excluded = excluded.saturating_add(inp.shipping_minor);
    }
    if program.exclude_giftcard_purchase {
        excluded = excluded.saturating_add(inp.giftcard_purchase_minor);
    }
    if program.exclude_credit_tender {
        excluded = excluded.saturating_add(inp.credit_tender_paid_minor);
    }
    Ok(net_items.saturating_sub(excluded).max(0))
}

pub fn apply_bps_floor(base: i64, bps: i64) -> Result<i64, EngineError> {
    if base <= 0 || bps <= 0 {
        return Ok(0);
    }
    let val = i128::from(base)
        .checked_mul(i128::from(bps))
        .ok_or(EngineError::MathOverflow)?
        / 10_000_i128;
    let clamped = i64::try_from(val).map_err(|_| EngineError::MathOverflow)?;
    Paise(clamped).validate_d1_safe()?;
    Ok(clamped)
}

pub fn evaluate_order_earn_points(
    program: &LoyaltyProgramDto,
    tier: Option<&LoyaltyTierDto>,
    active_rules: &[LoyaltyRuleDto],
    already_used_once_rule_ids: &[String],
    inp: &AwardOrderLoyaltyPointsInput,
    now_ms: i64,
) -> Result<ComputedOrderEarn, EngineError> {
    if !check_order_earn_trigger(program, inp) {
        return Ok(ComputedOrderEarn {
            trigger_deferred: true,
            ..Default::default()
        });
    }
    let eligible_minor = compute_eligible_spend_minor(program, inp)?;
    if eligible_minor < program.min_order_minor || eligible_minor <= 0 {
        return Ok(ComputedOrderEarn {
            eligible_spend_minor: eligible_minor,
            ..Default::default()
        });
    }

    let raw_base = i128::from(eligible_minor)
        .checked_mul(i128::from(program.earn_points_per_unit))
        .ok_or(EngineError::MathOverflow)?
        / i128::from(program.spend_unit_minor);
    let base_points = i64::try_from(raw_base).map_err(|_| EngineError::MathOverflow)?;
    let tier_bps = tier.map_or(10_000, |t| t.earn_multiplier_bps);
    let tier_adjusted = apply_bps_floor(base_points, tier_bps)?;

    let mut rule_bonus: i64 = 0;
    let mut matched = Vec::new();
    for rule in active_rules {
        if !rule.is_active {
            continue;
        }
        if rule.starts_at_ms.is_some_and(|s| now_ms < s)
            || rule.ends_at_ms.is_some_and(|e| now_ms > e)
        {
            continue;
        }
        if rule.once_per_customer
            && already_used_once_rule_ids.iter().any(|id| id == rule.id.as_str())
        {
            continue;
        }
        let applies = match rule.rule_kind {
            LoyaltyRuleKind::OrderEarn => {
                let min_cond = rule
                    .conditions
                    .get("min_spend_minor")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                eligible_minor >= min_cond
            }
            LoyaltyRuleKind::CategoryMultiplier => rule
                .conditions
                .get("category_slug")
                .and_then(|v| v.as_str())
                .is_some_and(|req_cat| inp.category_slugs.iter().any(|c| c.eq_ignore_ascii_case(req_cat))),
            LoyaltyRuleKind::Milestone | LoyaltyRuleKind::EventBonus => false,
        };
        if !applies {
            continue;
        }
        let mult_extra = if rule.multiplier_bps > 10_000 {
            let scaled = apply_bps_floor(tier_adjusted, rule.multiplier_bps)?;
            scaled.saturating_sub(tier_adjusted)
        } else {
            0
        };
        let mut this_rule = mult_extra
            .checked_add(rule.bonus_points)
            .ok_or(EngineError::MathOverflow)?;
        if let Some(cap) = rule.max_points_cap {
            this_rule = this_rule.min(cap);
        }
        if this_rule > 0 {
            rule_bonus = rule_bonus.checked_add(this_rule).ok_or(EngineError::MathOverflow)?;
            matched.push(rule.id.as_str().to_string());
        }
    }

    let total = tier_adjusted
        .checked_add(rule_bonus)
        .ok_or(EngineError::MathOverflow)?;
    Paise(total).validate_d1_safe()?;
    Ok(ComputedOrderEarn {
        trigger_deferred: false,
        eligible_spend_minor: eligible_minor,
        base_points,
        tier_adjusted_points: tier_adjusted,
        rule_bonus_points: rule_bonus,
        total_earned_points: total,
        matched_rule_ids: matched,
    })
}

/// Evaluates eligible tier strictly from `rolling_spend_minor` and honors `allow_tier_downgrade`.
pub fn resolve_tier_for_spend(
    tiers_asc: &[LoyaltyTierDto],
    rolling_spend_minor: i64,
    current_tier_rank: i64,
    allow_downgrade: bool,
) -> Option<LoyaltyTierDto> {
    let earned_best = tiers_asc
        .iter()
        .filter(|t| t.min_spend_minor <= rolling_spend_minor)
        .max_by_key(|t| (t.rank_order, t.min_spend_minor))
        .cloned();
    match (earned_best, allow_downgrade) {
        (Some(best), false) if best.rank_order < current_tier_rank => tiers_asc
            .iter()
            .find(|t| t.rank_order == current_tier_rank)
            .cloned()
            .or(Some(best)),
        (best, _) => best,
    }
}

pub fn compute_checkout_redemption_quote(
    program: &LoyaltyProgramDto,
    available_points: i64,
    order_payable_minor: i64,
) -> Result<LoyaltyCheckoutQuoteDto, EngineError> {
    if order_payable_minor < 0 {
        return Err(val_err("INVALID_ORDER_TOTAL", "order_payable_minor cannot be negative"));
    }
    Paise(order_payable_minor).validate_d1_safe()?;
    let max_credit_allowed = apply_bps_floor(order_payable_minor, program.max_redeem_bps)?;
    let max_pts_by_order = max_credit_allowed / program.redemption_value_per_point_minor.max(1);
    let capped_pts = available_points.max(0).min(max_pts_by_order);
    let redeemable_pts = if capped_pts < program.min_redeem_points {
        0
    } else {
        capped_pts
    };
    let credit = redeemable_pts
        .checked_mul(program.redemption_value_per_point_minor)
        .ok_or(EngineError::MathOverflow)?;
    Ok(LoyaltyCheckoutQuoteDto {
        available_points: available_points.max(0),
        max_redeemable_points_for_order: redeemable_pts,
        point_value_minor: program.redemption_value_per_point_minor,
        max_credit_minor: credit,
    })
}
