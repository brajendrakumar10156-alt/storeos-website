//! Currency/FX parameter resolution, customer/card velocity limits,
//! speculative workspace snapshot/rollback, and campaign budget reservation.

use crate::engine_rules::EvalWorkingLine;
use crate::models::{
    BudgetType, CalcKind, CampaignBudgetRecord, CampaignBudgetUsageRecord, PromotionAggregate,
    PromotionAppMethodRecord, PromotionLane,
};
use crate::models_eval::{
    AppliedPromotionBreakdown, GiftLineRecommendation, LineDiscountDelta, PaymentOfferOutcome,
    RejectionCode, ShippingDiscountDelta,
};
use crate::models_inputs::PromotionEvalContext;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::{HashMap, HashSet};
use storeos_currency::FxExchangeTable;
use storeos_kernel::types::{CampaignBudgetId, CurrencyCode, PromotionId};

#[derive(Clone, Debug)]
pub struct ResolvedFxParams {
    pub value_minor: i64,
    pub max_discount_minor: Option<i64>,
    pub first_item_value: i64,
    pub additional_item_value: i64,
    pub threshold_minor: i64,
    pub fx_rate_ppm: i64,
}

#[derive(Clone)]
pub struct SpeculativeWorkspace<'a> {
    pub working: Vec<EvalWorkingLine<'a>>,
    pub inc_remaining: Vec<i64>,
    pub shipping_remaining: Vec<i64>,
    pub applied: Vec<AppliedPromotionBreakdown>,
    pub applied_ids: HashSet<PromotionId>,
    pub applied_priorities: HashMap<PromotionId, i32>,
    pub applied_exclusions: HashMap<PromotionId, Vec<PromotionId>>,
    pub line_deltas: Vec<LineDiscountDelta>,
    pub shipping_deltas: Vec<ShippingDiscountDelta>,
    pub gift_recommendations: Vec<GiftLineRecommendation>,
    pub payment_offer: Option<PaymentOfferOutcome>,
    pub allotted_budget: HashMap<CampaignBudgetId, i64>,
}

impl<'a> SpeculativeWorkspace<'a> {
    pub fn new(ctx: &'a PromotionEvalContext) -> Self {
        let working: Vec<EvalWorkingLine<'a>> = ctx
            .lines
            .iter()
            .map(|line| {
                let qty = line.quantity.max(0);
                let base = line.unit_price_minor.max(0).saturating_mul(qty);
                let inc = line
                    .tax_inclusive_unit_minor
                    .unwrap_or(line.unit_price_minor)
                    .max(0)
                    .saturating_mul(qty);
                EvalWorkingLine {
                    input: line,
                    base_line_total_minor: base,
                    running_total_minor: base,
                    tax_inclusive_total_minor: inc,
                    remaining_buy_qty: qty,
                    remaining_target_qty: qty,
                }
            })
            .collect();
        let inc_remaining = working.iter().map(|w| w.tax_inclusive_total_minor).collect();
        let shipping_remaining = ctx
            .shipping_methods
            .iter()
            .map(|s| s.amount_minor.max(0))
            .collect();
        Self {
            working,
            inc_remaining,
            shipping_remaining,
            applied: Vec::new(),
            applied_ids: HashSet::new(),
            applied_priorities: HashMap::new(),
            applied_exclusions: HashMap::new(),
            line_deltas: Vec::new(),
            shipping_deltas: Vec::new(),
            gift_recommendations: Vec::new(),
            payment_offer: None,
            allotted_budget: HashMap::new(),
        }
    }

    pub fn merchandise_subtotal(&self) -> i64 {
        self.working
            .iter()
            .fold(0_i64, |acc, w| acc.saturating_add(w.running_total_minor))
    }

    pub fn merchandise_discount_total(&self) -> i64 {
        self.applied
            .iter()
            .filter(|a| {
                matches!(
                    a.lane,
                    PromotionLane::LineCatalog
                        | PromotionLane::BundleSetBuyGet
                        | PromotionLane::OrderBasket
                )
            })
            .fold(0_i64, |acc, a| acc.saturating_add(a.payable_discount_minor))
    }

    pub fn max_applied_priority(&self, merchandise_only: bool) -> i32 {
        self.applied
            .iter()
            .filter(|a| {
                !merchandise_only
                    || matches!(
                        a.lane,
                        PromotionLane::LineCatalog
                            | PromotionLane::BundleSetBuyGet
                            | PromotionLane::OrderBasket
                    )
            })
            .filter_map(|a| self.applied_priorities.get(&a.promotion_id).copied())
            .max()
            .unwrap_or(i32::MIN)
    }

    pub fn total_discount_all_lanes(&self) -> i64 {
        self.applied
            .iter()
            .fold(0_i64, |acc, a| acc.saturating_add(a.payable_discount_minor))
    }

    pub fn conflicts_with(&self, cand: &PromotionAggregate) -> bool {
        let p = &cand.promotion;
        if p.exclusion_ids.iter().any(|ex| self.applied_ids.contains(ex)) {
            return true;
        }
        self.applied_exclusions
            .values()
            .any(|exs| exs.contains(&p.id))
    }
}

pub fn resolve_app_method_fx(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    fx_table: Option<&FxExchangeTable>,
) -> Result<ResolvedFxParams, RejectionCode> {
    let p = &agg.promotion;
    let Some(am) = &agg.app_method else {
        return Ok(ResolvedFxParams {
            value_minor: 0,
            max_discount_minor: None,
            first_item_value: 0,
            additional_item_value: 0,
            threshold_minor: 0,
            fx_rate_ppm: 1_000_000,
        });
    };

    if !p.currency_codes.is_empty()
        && !p
            .currency_codes
            .iter()
            .any(|c| c.eq_ignore_ascii_case(ctx.currency_code.as_str()))
        && !p.allow_fx_conversion
    {
        return Err(RejectionCode::CurrencyMismatch);
    }

    let Some(src_raw) = am.currency_code.as_deref() else {
        return Ok(default_fx_params(am));
    };
    if src_raw.eq_ignore_ascii_case(ctx.currency_code.as_str()) {
        return Ok(default_fx_params(am));
    }
    if matches!(am.calc_kind, CalcKind::Percentage) && am.max_discount_minor.is_none() {
        return Ok(default_fx_params(am));
    }
    if !p.allow_fx_conversion {
        return Err(RejectionCode::CurrencyMismatch);
    }
    let Some(table) = fx_table else {
        return Err(RejectionCode::CurrencyMismatch);
    };
    let Ok(src_curr) = CurrencyCode::parse(src_raw) else {
        return Err(RejectionCode::CurrencyMismatch);
    };

    let convert_one = |amt: i64| -> Result<i64, RejectionCode> {
        if amt <= 0 {
            return Ok(0);
        }
        table
            .convert_minor(src_curr, ctx.currency_code, amt, ctx.eval_time_ms)
            .map(|o| o.converted_minor)
            .map_err(|_| RejectionCode::CurrencyMismatch)
    };

    Ok(ResolvedFxParams {
        value_minor: convert_one(am.value_minor)?,
        max_discount_minor: match am.max_discount_minor {
            Some(m) => Some(convert_one(m)?),
            None => None,
        },
        first_item_value: convert_one(am.first_item_value)?,
        additional_item_value: convert_one(am.additional_item_value)?,
        threshold_minor: convert_one(am.threshold_minor)?,
        fx_rate_ppm: compute_fx_rate_ppm(table, src_curr, ctx.currency_code, ctx.eval_time_ms),
    })
}

fn default_fx_params(am: &PromotionAppMethodRecord) -> ResolvedFxParams {
    ResolvedFxParams {
        value_minor: am.value_minor,
        max_discount_minor: am.max_discount_minor,
        first_item_value: am.first_item_value,
        additional_item_value: am.additional_item_value,
        threshold_minor: am.threshold_minor,
        fx_rate_ppm: 1_000_000,
    }
}

fn compute_fx_rate_ppm(
    table: &FxExchangeTable,
    src_curr: CurrencyCode,
    dst_curr: CurrencyCode,
    now_ms: i64,
) -> i64 {
    let unit = i64::from(src_curr.minor_unit_scale());
    if let Ok(out) = table.convert_minor(src_curr, dst_curr, unit, now_ms) {
        let dst_scale = Decimal::from(dst_curr.minor_unit_scale());
        let ratio = Decimal::from(out.converted_minor)
            .checked_div(dst_scale)
            .unwrap_or(Decimal::ONE);
        let scaled = ratio
            .checked_mul(Decimal::from(1_000_000_i64))
            .unwrap_or(Decimal::from(1_000_000_i64))
            .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
        return i64::try_from(scaled).unwrap_or(1_000_000);
    }
    1_000_000
}

pub fn check_customer_and_limits(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    per_cust_redemptions: &HashMap<PromotionId, i64>,
) -> Result<(), RejectionCode> {
    let p = &agg.promotion;
    if let Some(limit) = p.per_customer_limit {
        if ctx.customer_id.is_none() && ctx.customer_identity_hmac.is_none() {
            return Err(RejectionCode::CustomerLimitOrIdentityRequired);
        }
        let used = per_cust_redemptions.get(&p.id).copied().unwrap_or(0);
        if used >= limit {
            return Err(RejectionCode::BudgetOrUsageExhausted);
        }
    }
    if p.per_card_alias_limit.is_some()
        && ctx
            .payment
            .as_ref()
            .and_then(|pay| pay.card_alias_hmac.as_ref())
            .is_none()
        && matches!(p.lane, PromotionLane::PaymentOffer)
    {
        return Err(RejectionCode::CustomerLimitOrIdentityRequired);
    }
    Ok(())
}

/// Checks campaign budget capacity and converts cart spend into budget currency when FX is opted in.
pub fn check_budget_capacity(
    ctx: &PromotionEvalContext,
    budget: &CampaignBudgetRecord,
    budget_usages: &HashMap<CampaignBudgetId, CampaignBudgetUsageRecord>,
    allotted: &HashMap<CampaignBudgetId, i64>,
    fx_table: Option<&FxExchangeTable>,
    cart_discount_minor: i64,
) -> Result<(CampaignBudgetId, i64), RejectionCode> {
    let already_allotted = allotted.get(&budget.id).copied().unwrap_or(0);
    match budget.budget_type {
        BudgetType::Usage => {
            if let Some(limit) = budget.limit_minor
                && budget.used_minor.saturating_add(already_allotted).saturating_add(1) > limit
            {
                return Err(RejectionCode::BudgetOrUsageExhausted);
            }
            Ok((budget.id.clone(), 1))
        }
        BudgetType::UseByAttribute => {
            let attr_used = budget_usages.get(&budget.id).map_or(0, |u| u.used_minor);
            if let Some(limit) = budget.limit_per_attr_minor
                && attr_used.saturating_add(already_allotted).saturating_add(1) > limit
            {
                return Err(RejectionCode::BudgetOrUsageExhausted);
            }
            Ok((budget.id.clone(), 1))
        }
        BudgetType::Spend | BudgetType::SpendByAttribute => {
            let debit = convert_cart_to_budget_currency(
                ctx,
                budget,
                fx_table,
                cart_discount_minor,
            )?;
            let base_used = if budget.budget_type == BudgetType::SpendByAttribute {
                budget_usages.get(&budget.id).map_or(0, |u| u.used_minor)
            } else {
                budget.used_minor
            };
            let limit = if budget.budget_type == BudgetType::SpendByAttribute {
                budget.limit_per_attr_minor
            } else {
                budget.limit_minor
            };
            if let Some(lim) = limit
                && base_used.saturating_add(already_allotted).saturating_add(debit) > lim
            {
                return Err(RejectionCode::BudgetOrUsageExhausted);
            }
            Ok((budget.id.clone(), debit))
        }
    }
}

fn convert_cart_to_budget_currency(
    ctx: &PromotionEvalContext,
    budget: &CampaignBudgetRecord,
    fx_table: Option<&FxExchangeTable>,
    cart_discount_minor: i64,
) -> Result<i64, RejectionCode> {
    let Some(b_cur_raw) = budget.currency_code.as_deref() else {
        return Ok(cart_discount_minor);
    };
    if b_cur_raw.eq_ignore_ascii_case(ctx.currency_code.as_str()) {
        return Ok(cart_discount_minor);
    }
    if !budget.allow_fx_conversion {
        return Err(RejectionCode::CurrencyMismatch);
    }
    let Some(table) = fx_table else {
        return Err(RejectionCode::CurrencyMismatch);
    };
    let Ok(dst_curr) = CurrencyCode::parse(b_cur_raw) else {
        return Err(RejectionCode::CurrencyMismatch);
    };
    table
        .convert_minor(ctx.currency_code, dst_curr, cart_discount_minor, ctx.eval_time_ms)
        .map(|o| o.converted_minor)
        .map_err(|_| RejectionCode::CurrencyMismatch)
}
