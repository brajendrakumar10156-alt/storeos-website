//! 5-Lane Waterfall Promotion Engine: `LineCatalog -> BundleSetBuyGet -> OrderBasket -> Shipping -> PaymentOffer`
//! with speculative `Exclusive` competition, `BestInLane`, dynamic post-discount re-testing,
//! zero-benefit pruning, `is_tax_inclusive`, and opt-in FX conversion.

use crate::engine_calc_fx_budget::{
    check_budget_capacity, check_customer_and_limits, resolve_app_method_fx, SpeculativeWorkspace,
};
use crate::engine_calc_helpers::apply_standard_or_special_promo;
use crate::engine_calc_special::prepare_applicable_candidates;
use crate::engine_calc_targeting::exclusive_beats_stack;
use crate::engine_rules::evaluate_promotion_eligibility;
use crate::models::{
    CampaignBudgetUsageRecord, DocumentKind, ExclusiveScope, PromoBitmask, PromotionAggregate,
    PromotionCodeRecord, PromotionLane, SelectionStrategy, StackingMode,
};
use crate::models_eval::{
    AppliedPromotionBreakdown, PromotionEvalResult, RejectionCode, RejectionDiagnostic,
};
use crate::models_inputs::PromotionEvalContext;
use crate::models_rules::PreviewEligibilityHint;
use std::collections::HashMap;
use storeos_currency::FxExchangeTable;
use storeos_kernel::types::{CampaignBudgetId, EngineError, PromotionId};

struct EvalRunner<'a> {
    ctx: &'a PromotionEvalContext,
    avail_stock: &'a HashMap<String, i64>,
    budget_usages: &'a HashMap<CampaignBudgetId, CampaignBudgetUsageRecord>,
    per_cust_redemptions: &'a HashMap<PromotionId, i64>,
    fx_table: Option<FxExchangeTable>,
    parked_valid_codes: Vec<String>,
    preview_hints: Vec<PreviewEligibilityHint>,
    diagnostics: Vec<RejectionDiagnostic>,
}

/// Evaluates candidate promotions across 5 deterministic lanes with speculative `Exclusive` competition.
pub fn evaluate_promotions_pipeline(
    ctx: &PromotionEvalContext,
    candidates: &[PromotionAggregate],
    avail_stock: &HashMap<String, i64>,
    budget_usages: &HashMap<CampaignBudgetId, CampaignBudgetUsageRecord>,
    per_cust_redemptions: &HashMap<PromotionId, i64>,
    hmac_pepper: &[u8],
) -> Result<PromotionEvalResult, EngineError> {
    evaluate_promotions_pipeline_with_codes(ctx, candidates, avail_stock, budget_usages, per_cust_redemptions, hmac_pepper, &[])
}

pub fn evaluate_promotions_pipeline_with_codes(
    ctx: &PromotionEvalContext,
    candidates: &[PromotionAggregate],
    avail_stock: &HashMap<String, i64>,
    budget_usages: &HashMap<CampaignBudgetId, CampaignBudgetUsageRecord>,
    per_cust_redemptions: &HashMap<PromotionId, i64>,
    _hmac_pepper: &[u8],
    matched_batch_codes: &[(String, PromotionCodeRecord)],
) -> Result<PromotionEvalResult, EngineError> {
    for line in &ctx.lines {
        if line.quantity < 0 || line.unit_price_minor < 0 || line.tax_inclusive_unit_minor.is_some_and(|v| v < 0) {
            return Err(crate::errors::PromotionModuleError::Validation {
                code: "NEGATIVE_LINE_VALUE",
                message: format!("Line '{}' has negative quantity or unit price", line.line_id),
            }.into());
        }
    }
    let prepared = prepare_applicable_candidates(ctx, candidates, matched_batch_codes);
    let mut runner = EvalRunner {
        ctx,
        avail_stock,
        budget_usages,
        per_cust_redemptions,
        fx_table: ctx.fx_snapshot.as_ref().map(|s| s.to_fx_table()),
        parked_valid_codes: prepared.parked_valid_codes,
        preview_hints: Vec::new(),
        diagnostics: prepared.diagnostics,
    };

    let applicable = prepared.applicable;
    let initial_ws = SpeculativeWorkspace::new(ctx);
    let mut ws = initial_ws.clone();

    for lane in [
        PromotionLane::LineCatalog,
        PromotionLane::BundleSetBuyGet,
        PromotionLane::OrderBasket,
    ] {
        let lane_cands: Vec<&PromotionAggregate> = applicable
            .iter()
            .copied()
            .filter(|a| a.promotion.lane == lane && !is_global_exclusive(a))
            .collect();
        runner.run_lane(&lane_cands, &mut ws, true, false)?;
    }

    let merch_exclusives: Vec<&PromotionAggregate> = applicable
        .iter()
        .copied()
        .filter(|a| {
            matches!(
                a.promotion.lane,
                PromotionLane::LineCatalog
                    | PromotionLane::BundleSetBuyGet
                    | PromotionLane::OrderBasket
            ) && is_exclusive_promo(a)
                && a.promotion.exclusive_scope == ExclusiveScope::MerchandiseLanes1To3
        })
        .collect();
    runner.compete_outer_exclusives(&merch_exclusives, &initial_ws, &mut ws, true)?;

    if ctx.recalculate_shipping_promotions {
        let ship_cands: Vec<&PromotionAggregate> = applicable
            .iter()
            .copied()
            .filter(|a| a.promotion.lane == PromotionLane::Shipping && !is_global_exclusive(a))
            .collect();
        runner.run_lane(&ship_cands, &mut ws, false, false)?;
    }

    if ctx.payment.is_some() {
        let pay_cands: Vec<&PromotionAggregate> = applicable
            .iter()
            .copied()
            .filter(|a| a.promotion.lane == PromotionLane::PaymentOffer && !is_global_exclusive(a))
            .collect();
        runner.run_lane(&pay_cands, &mut ws, false, true)?;
    }

    let global_exclusives: Vec<&PromotionAggregate> = applicable
        .iter()
        .copied()
        .filter(|a| {
            is_global_exclusive(a)
                && (ctx.recalculate_shipping_promotions || a.promotion.lane != PromotionLane::Shipping)
        })
        .collect();
    runner.compete_outer_exclusives(&global_exclusives, &initial_ws, &mut ws, false)?;

    runner.assemble_result(ws)
}

impl<'a> EvalRunner<'a> {
    fn run_lane(
        &mut self,
        cands: &[&PromotionAggregate],
        ws: &mut SpeculativeWorkspace<'a>,
        exclude_outer_exclusives: bool,
        force_single_winner: bool,
    ) -> Result<(), EngineError> {
        let mut stackables = Vec::new();
        let mut best_in_lane = Vec::new();
        let mut same_lane_excl = Vec::new();

        for &agg in cands {
            if is_exclusive_promo(agg) {
                if !exclude_outer_exclusives
                    || matches!(
                        agg.promotion.exclusive_scope,
                        ExclusiveScope::SameLaneOnly | ExclusiveScope::None
                    )
                {
                    same_lane_excl.push(agg);
                }
            } else if force_single_winner
                || agg.promotion.stacking_mode == StackingMode::BestInLane
                || agg.promotion.bitmask.contains(PromoBitmask::BEST_IN_LANE)
            {
                best_in_lane.push(agg);
            } else {
                stackables.push(agg);
            }
        }

        let lane_entry = ws.clone();
        let mut max_prio = i32::MIN;
        for agg in stackables {
            if let Some((_, prio)) = self.try_apply_candidate(agg, ws)? {
                max_prio = max_prio.max(prio);
            }
        }

        if !best_in_lane.is_empty() {
            let post_stack = ws.clone();
            if let Some((best_ws, _, best_prio)) =
                self.pick_best_speculative(&best_in_lane, &post_stack)?
            {
                *ws = best_ws;
                max_prio = max_prio.max(best_prio);
            }
        }

        if !same_lane_excl.is_empty()
            && let Some((excl_ws, winner_agg, winner_prio)) =
                self.pick_best_speculative(&same_lane_excl, &lane_entry)?
        {
            let stack_gain = ws
                .total_discount_all_lanes()
                .saturating_sub(lane_entry.total_discount_all_lanes());
            let excl_gain = excl_ws
                .total_discount_all_lanes()
                .saturating_sub(lane_entry.total_discount_all_lanes());
            let wins = exclusive_beats_stack(winner_agg.promotion.selection_strategy, winner_prio, max_prio, excl_gain, stack_gain);
            if wins {
                self.record_rolled_back(&lane_entry, ws);
                *ws = excl_ws;
            } else {
                self.push_diag(winner_agg, RejectionCode::ExcludedOrOutbidInLane, None);
            }
        }
        Ok(())
    }

    fn compete_outer_exclusives(
        &mut self,
        exclusives: &[&PromotionAggregate],
        initial_ws: &SpeculativeWorkspace<'a>,
        ws: &mut SpeculativeWorkspace<'a>,
        merchandise_only: bool,
    ) -> Result<(), EngineError> {
        if exclusives.is_empty() {
            return Ok(());
        }
        let Some((excl_ws, winner_agg, winner_prio)) =
            self.pick_best_speculative(exclusives, initial_ws)?
        else {
            return Ok(());
        };
        let stack_total = if merchandise_only {
            ws.merchandise_discount_total()
        } else {
            ws.total_discount_all_lanes()
        };
        let excl_total = if merchandise_only {
            excl_ws.merchandise_discount_total()
        } else {
            excl_ws.total_discount_all_lanes()
        };
        let max_stack_prio = ws.max_applied_priority(merchandise_only);
        let wins = exclusive_beats_stack(winner_agg.promotion.selection_strategy, winner_prio, max_stack_prio, excl_total, stack_total);
        if wins {
            self.record_rolled_back(initial_ws, ws);
            *ws = excl_ws;
        } else {
            self.push_diag(winner_agg, RejectionCode::ExcludedOrOutbidInLane, None);
        }
        Ok(())
    }

    fn pick_best_speculative<'b>(
        &mut self,
        pool: &[&'b PromotionAggregate],
        base: &SpeculativeWorkspace<'a>,
    ) -> Result<Option<(SpeculativeWorkspace<'a>, &'b PromotionAggregate, i32)>, EngineError> {
        let mut best: Option<(SpeculativeWorkspace<'a>, &'b PromotionAggregate, i32, i64)> = None;
        for &agg in pool {
            let mut probe = base.clone();
            let Some((bd, prio)) = self.try_apply_candidate(agg, &mut probe)? else {
                continue;
            };
            let gain = bd.payable_discount_minor;
            let replace = match &best {
                None => true,
                Some((_, b_agg, b_prio, b_gain)) => {
                    if agg.promotion.selection_strategy == SelectionStrategy::Priority
                        || b_agg.promotion.selection_strategy == SelectionStrategy::Priority
                    {
                        (prio, gain) > (*b_prio, *b_gain)
                    } else {
                        (gain, prio) > (*b_gain, *b_prio)
                    }
                }
            };
            if replace {
                if let Some((_, prev_agg, _, _)) = best.take() {
                    self.push_diag(prev_agg, RejectionCode::ExcludedOrOutbidInLane, None);
                }
                best = Some((probe, agg, prio, gain));
            } else {
                self.push_diag(agg, RejectionCode::ExcludedOrOutbidInLane, None);
            }
        }
        Ok(best.map(|(w, a, p, _)| (w, a, p)))
    }

    fn try_apply_candidate(
        &mut self,
        agg: &PromotionAggregate,
        ws: &mut SpeculativeWorkspace<'a>,
    ) -> Result<Option<(AppliedPromotionBreakdown, i32)>, EngineError> {
        let p = &agg.promotion;
        if ws.applied_ids.contains(&p.id) || ws.conflicts_with(agg) {
            self.push_diag(agg, RejectionCode::ExcludedOrOutbidInLane, None);
            return Ok(None);
        }
        let outcome =
            evaluate_promotion_eligibility(self.ctx, agg, ws.merchandise_subtotal(), &ws.working);
        if !outcome.matched {
            if let Some(hint) = outcome.preview_hint {
                self.preview_hints.push(hint);
            }
            let code = if p.block_quotes_and_rfp
                && (self.ctx.disable_promotions
                    || matches!(self.ctx.document_kind, DocumentKind::Quote | DocumentKind::Rfp))
            {
                RejectionCode::DocumentsPromotionsDisabled
            } else {
                RejectionCode::RuleConditionUnmet
            };
            self.push_diag(agg, code, outcome.rejection_reason);
            return Ok(None);
        }
        if let Err(code) = check_customer_and_limits(self.ctx, agg, self.per_cust_redemptions) {
            self.push_diag(agg, code, None);
            return Ok(None);
        }

        let fx = match resolve_app_method_fx(self.ctx, agg, self.fx_table.as_ref()) {
            Ok(f) => f,
            Err(code) => {
                self.push_diag(agg, code, None);
                return Ok(None);
            }
        };

        let mut probe = ws.clone();
        let Some(breakdown) =
            apply_standard_or_special_promo(self.ctx, agg, &fx, &mut probe, self.avail_stock)?
        else {
            self.push_diag(agg, RejectionCode::ZeroBenefitPruned, None);
            return Ok(None);
        };

        if let Some(budget) = &agg.campaign_budget {
            match check_budget_capacity(
                self.ctx,
                budget,
                self.budget_usages,
                &probe.allotted_budget,
                self.fx_table.as_ref(),
                breakdown.payable_discount_minor,
            ) {
                Ok((bid, debit)) => {
                    let entry = probe.allotted_budget.entry(bid).or_insert(0);
                    *entry = entry.saturating_add(debit);
                }
                Err(code) => {
                    self.push_diag(agg, code, None);
                    return Ok(None);
                }
            }
        }

        probe.applied_ids.insert(p.id.clone());
        probe.applied_priorities.insert(p.id.clone(), p.priority);
        probe
            .applied_exclusions
            .insert(p.id.clone(), p.exclusion_ids.clone());
        probe.applied.push(breakdown.clone());
        *ws = probe;
        Ok(Some((breakdown, p.priority)))
    }

    fn record_rolled_back(
        &mut self,
        kept: &SpeculativeWorkspace<'a>,
        discarded: &SpeculativeWorkspace<'a>,
    ) {
        for bd in &discarded.applied {
            if !kept.applied_ids.contains(&bd.promotion_id) {
                self.diagnostics.push(RejectionDiagnostic {
                    code_or_promo: bd
                        .code
                        .clone()
                        .unwrap_or_else(|| bd.promotion_id.as_str().to_string()),
                    rejection_code: RejectionCode::ExcludedOrOutbidInLane,
                    detail: Some("Outbid by Exclusive promotion".to_string()),
                });
            }
        }
    }

    fn push_diag(&mut self, agg: &PromotionAggregate, code: RejectionCode, detail: Option<String>) {
        self.diagnostics.push(RejectionDiagnostic {
            code_or_promo: agg
                .promotion
                .code
                .clone()
                .unwrap_or_else(|| agg.promotion.id.as_str().to_string()),
            rejection_code: code,
            detail,
        });
    }

    fn assemble_result(self, ws: SpeculativeWorkspace<'a>) -> Result<PromotionEvalResult, EngineError> {
        let total_merchandise_discount_minor = ws.merchandise_discount_total();
        let total_shipping_discount_minor = ws
            .shipping_deltas
            .iter()
            .fold(0_i64, |acc, s| acc.saturating_add(s.discount_minor));
        let total_payment_discount_minor = ws
            .payment_offer
            .as_ref()
            .map_or(0, |o| o.instant_discount_minor);
        let total_cashback_minor = ws.payment_offer.as_ref().map_or(0, |o| o.cashback_minor);
        let post_promo_subtotal_minor = ws.merchandise_subtotal();
        let mut res = PromotionEvalResult {
            applied_promotions: ws.applied,
            line_deltas: ws.line_deltas,
            shipping_deltas: ws.shipping_deltas,
            gift_recommendations: ws.gift_recommendations,
            payment_offer: ws.payment_offer,
            hsn_gst_discounts: Vec::new(),
            post_tax_cash_discount_minor: 0,
            total_merchandise_discount_minor,
            total_shipping_discount_minor,
            total_payment_discount_minor,
            total_cashback_minor,
            post_promo_subtotal_minor,
            parked_valid_codes: self.parked_valid_codes,
            preview_hints: self.preview_hints,
            diagnostics: self.diagnostics,
        };
        crate::engine_gst_split::enrich_result_gst_and_sellers(self.ctx, &mut res)?;
        Ok(res)
    }
}

fn is_exclusive_promo(agg: &PromotionAggregate) -> bool {
    let p = &agg.promotion;
    p.stacking_mode == StackingMode::Exclusive
        || p.prevent_combination
        || p.bitmask.contains(PromoBitmask::EXCLUSIVE)
}

fn is_global_exclusive(agg: &PromotionAggregate) -> bool {
    is_exclusive_promo(agg) && agg.promotion.exclusive_scope == ExclusiveScope::GlobalSitewide
}
