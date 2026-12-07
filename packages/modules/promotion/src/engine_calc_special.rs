//! Shipping & PaymentOffer lane calculators, bundle finalizers, coupon preparation, and
//! default seller/GST breakdown builders.

use crate::engine_bundles::BundleCalcOutcome;
use crate::engine_calc_fx_budget::{ResolvedFxParams, SpeculativeWorkspace};
use crate::engine_calc_helpers::eligible_line_indices_for_promo;
use crate::engine_slabs::{extract_ex_tax_discount, largest_remainder_allocate};
use crate::models::{
    CalcKind, CostBearer, PromoCodeStatus, PromoStatus, PromoType, PromotionAggregate,
    PromotionCodeRecord, TargetType,
};
use crate::models_eval::{
    AppliedPromotionBreakdown, GstDiscountBreakdown, HsnGstDiscountShare, LineDiscountDelta,
    PaymentOfferOutcome, RejectionCode, RejectionDiagnostic, SellerAttributionSummary,
    SellerShareAllocation, ShippingDiscountDelta,
};
use crate::models_inputs::PromotionEvalContext;
use crate::validators::normalize_coupon_code;
use std::collections::{HashMap, HashSet};
use storeos_kernel::types::{EngineError, Paise, PromotionId};

pub struct PreparedCandidates<'a> {
    pub applicable: Vec<&'a PromotionAggregate>,
    pub parked_valid_codes: Vec<String>,
    pub diagnostics: Vec<RejectionDiagnostic>,
}

fn promo_type_rank(pt: PromoType) -> u8 {
    match pt {
        PromoType::SetBundle => 4,
        PromoType::BuyGet => 3,
        PromoType::TieredScheme => 2,
        PromoType::AutoGift => 1,
        PromoType::Standard | PromoType::PaymentOffer => 0,
    }
}

pub fn prepare_applicable_candidates<'a>(
    ctx: &PromotionEvalContext,
    candidates: &'a [PromotionAggregate],
    matched_batch_codes: &[(String, PromotionCodeRecord)],
) -> PreparedCandidates<'a> {
    let mut entered_codes = HashSet::new();
    let mut parked_codes = HashSet::new();
    let mut matched_entered = HashSet::new();
    let mut parked_valid_codes = Vec::new();
    let mut diagnostics = Vec::new();
    let mut usable_batch_by_promo: HashMap<PromotionId, Vec<String>> = HashMap::new();

    for (raw_norm, cr) in matched_batch_codes {
        let used_or_revoked = matches!(cr.status, PromoCodeStatus::Revoked | PromoCodeStatus::Used)
            || cr.used_count.saturating_add(cr.usage_claims_count) >= cr.usage_limit;
        let single_use_conflict = cr.usage_limit == 1
            && (cr.status == PromoCodeStatus::Claimed
                || (cr.status == PromoCodeStatus::Held
                    && cr.held_cart_id.as_deref() != Some(ctx.order_or_cart_id.as_str())
                    && cr.held_until_ms.is_some_and(|exp| exp > ctx.eval_time_ms)));
        if !used_or_revoked && !single_use_conflict {
            usable_batch_by_promo
                .entry(cr.promotion_id.clone())
                .or_default()
                .push(raw_norm.clone());
        }
    }

    for raw in &ctx.entered_coupon_codes {
        match normalize_coupon_code(raw) {
            Ok(norm) => {
                entered_codes.insert(norm);
            }
            Err(_) => diagnostics.push(RejectionDiagnostic {
                code_or_promo: raw.clone(),
                rejection_code: RejectionCode::PromotionNotApplicable,
                detail: Some("Invalid coupon code format".to_string()),
            }),
        }
    }
    for raw in &ctx.parked_coupon_codes {
        if let Ok(norm) = normalize_coupon_code(raw) {
            parked_codes.insert(norm);
        }
    }

    let mut applicable = Vec::new();
    for agg in candidates {
        let p = &agg.promotion;
        if p.is_automatic {
            applicable.push(agg);
            continue;
        }
        let mut admitted = false;
        if let Some(code_raw) = &p.code {
            let norm = code_raw.trim().to_ascii_uppercase();
            let in_entered = entered_codes.contains(&norm);
            let in_parked = parked_codes.contains(&norm);
            if in_entered || in_parked {
                matched_entered.insert(norm.clone());
                if in_parked && p.status == PromoStatus::Active {
                    parked_valid_codes.push(norm);
                }
                admitted = true;
            }
        }
        if !admitted
            && let Some(batch_norms) = usable_batch_by_promo.get(&p.id)
        {
            for norm in batch_norms {
                let in_entered = entered_codes.contains(norm);
                let in_parked = parked_codes.contains(norm);
                if in_entered || in_parked {
                    matched_entered.insert(norm.clone());
                    if in_parked && p.status == PromoStatus::Active {
                        parked_valid_codes.push(norm.clone());
                    }
                    admitted = true;
                }
            }
        }
        if admitted {
            applicable.push(agg);
        }
    }

    for code in entered_codes {
        if !matched_entered.contains(&code) {
            diagnostics.push(RejectionDiagnostic {
                code_or_promo: code,
                rejection_code: RejectionCode::PromotionNotApplicable,
                detail: Some("Coupon code did not match an eligible campaign".to_string()),
            });
        }
    }

    applicable.sort_by(|a, b| {
        let pa = &a.promotion;
        let pb = &b.promotion;
        let eff_a = a.app_method.as_ref().map_or(0, |m| m.value_minor.max(i64::from(m.rate_bps)));
        let eff_b = b.app_method.as_ref().map_or(0, |m| m.value_minor.max(i64::from(m.rate_bps)));
        pb.priority
            .cmp(&pa.priority)
            .then_with(|| promo_type_rank(pb.promo_type).cmp(&promo_type_rank(pa.promo_type)))
            .then_with(|| pa.is_automatic.cmp(&pb.is_automatic))
            .then_with(|| eff_b.cmp(&eff_a))
            .then_with(|| pa.id.as_str().cmp(pb.id.as_str()))
    });

    PreparedCandidates {
        applicable,
        parked_valid_codes,
        diagnostics,
    }
}

pub fn apply_shipping_promo(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    fx: &ResolvedFxParams,
    ws: &mut SpeculativeWorkspace<'_>,
) -> Result<Option<AppliedPromotionBreakdown>, EngineError> {
    if ctx.shipping_methods.is_empty() {
        return Ok(None);
    }
    let Some(am) = &agg.app_method else {
        return Ok(None);
    };
    let p = &agg.promotion;
    let mut eligible_rem: Vec<i64> = Vec::with_capacity(ws.shipping_remaining.len());
    for (idx, sm) in ctx.shipping_methods.iter().enumerate() {
        let seller_ok = p
            .seller_id
            .as_deref()
            .is_none_or(|s| sm.seller_id.as_deref() == Some(s));
        let rem = if seller_ok {
            ws.shipping_remaining.get(idx).copied().unwrap_or(0)
        } else {
            0
        };
        eligible_rem.push(rem);
    }
    let all_ineligible = !am.free_shipping_override
        && !ctx.lines.is_empty()
        && ctx.lines.iter().all(|l| l.free_shipping_ineligible);
    let total_rem: i64 = eligible_rem.iter().fold(0_i64, |a, &b| a.saturating_add(b));
    if all_ineligible || total_rem <= 0 {
        return Ok(None);
    }
    let allocs = match am.calc_kind {
        CalcKind::Percentage | CalcKind::PercentWithCap => {
            let mut per_m = Vec::with_capacity(eligible_rem.len());
            for &rem in &eligible_rem {
                per_m.push(Paise(rem).mul_bps_half_up(u32::from(am.rate_bps))?.0);
            }
            if let Some(cap) = fx.max_discount_minor {
                let raw: i64 = per_m.iter().fold(0_i64, |a, &b| a.saturating_add(b));
                if raw > cap.max(0) {
                    largest_remainder_allocate(cap.max(0), &eligible_rem)?
                } else {
                    per_m
                }
            } else {
                per_m
            }
        }
        CalcKind::Fixed | CalcKind::PriceSack => {
            largest_remainder_allocate(fx.value_minor.max(0), &eligible_rem)?
        }
        _ => vec![0; eligible_rem.len()],
    };

    let mut total_ship_disc = 0_i64;
    for (idx, sm) in ctx.shipping_methods.iter().enumerate() {
        let d = allocs
            .get(idx)
            .copied()
            .unwrap_or(0)
            .min(eligible_rem.get(idx).copied().unwrap_or(0));
        if d > 0 {
            if let Some(slot) = ws.shipping_remaining.get_mut(idx) {
                *slot = slot.saturating_sub(d).max(0);
            }
            total_ship_disc = total_ship_disc.saturating_add(d);
            ws.shipping_deltas.push(ShippingDiscountDelta {
                shipping_method_id: sm.shipping_method_id.clone(),
                promotion_id: p.id.clone(),
                discount_minor: d,
                ex_tax_discount_minor: d,
            });
        }
    }
    if total_ship_disc <= 0 {
        return Ok(None);
    }
    let all_free = !ws.shipping_remaining.is_empty() && ws.shipping_remaining.iter().all(|&r| r == 0);
    Ok(Some(build_applied_breakdown(
        agg,
        fx,
        total_ship_disc,
        total_ship_disc,
        0,
        all_free,
        &[],
    )))
}

pub fn apply_payment_offer_promo(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    fx: &ResolvedFxParams,
    ws: &mut SpeculativeWorkspace<'_>,
) -> Result<Option<AppliedPromotionBreakdown>, EngineError> {
    let Some(payment) = &ctx.payment else {
        return Ok(None);
    };
    let Some(am) = &agg.app_method else {
        return Ok(None);
    };
    let p = &agg.promotion;
    let eligible_idxs = eligible_line_indices_for_promo(ctx, agg, ws.merchandise_subtotal(), &ws.working);
    let mut merch_weights = Vec::with_capacity(eligible_idxs.len());
    let mut merch_rem = 0_i64;
    for &i in &eligible_idxs {
        let w = if p.is_tax_inclusive {
            ws.inc_remaining.get(i).copied().unwrap_or(0)
        } else {
            ws.working.get(i).map_or(0, |wl| wl.running_total_minor)
        };
        merch_weights.push((i, w));
        merch_rem = merch_rem.saturating_add(w);
    }
    let ship_rem: i64 = ctx
        .shipping_methods
        .iter()
        .enumerate()
        .filter(|(_, sm)| p.seller_id.as_deref().is_none_or(|s| sm.seller_id.as_deref() == Some(s)))
        .map(|(i, _)| ws.shipping_remaining.get(i).copied().unwrap_or(0))
        .fold(0_i64, |a, b| a.saturating_add(b));
    let base = match am.target_type {
        TargetType::PaymentFee => payment.gateway_fee_minor.max(0),
        TargetType::Items => merch_rem,
        TargetType::ShippingMethods => ship_rem,
        _ => merch_rem.saturating_add(ship_rem),
    };
    if base <= 0 {
        return Ok(None);
    }
    let raw = match am.calc_kind {
        CalcKind::Percentage | CalcKind::PercentWithCap => {
            let pct = Paise(base).mul_bps_half_up(u32::from(am.rate_bps))?.0;
            fx.max_discount_minor.map_or(pct, |c| pct.min(c.max(0)))
        }
        CalcKind::Fixed | CalcKind::PriceSack => fx.value_minor.max(0),
        _ => 0,
    };
    let instant_disc = raw.min(base);
    if instant_disc <= 0 {
        return Ok(None);
    }
    let ex_disc = if p.is_tax_inclusive && !merch_weights.is_empty() && am.target_type != TargetType::PaymentFee {
        let weights: Vec<i64> = merch_weights.iter().map(|&(_, w)| w).collect();
        let allocs = largest_remainder_allocate(instant_disc.min(merch_rem), &weights)?;
        let mut ex_sum = instant_disc.saturating_sub(merch_rem).max(0);
        for ((idx, _), share) in merch_weights.iter().zip(allocs) {
            if let Some(wl) = ws.working.get(*idx) {
                ex_sum = ex_sum.saturating_add(extract_ex_tax_discount(share, wl.input.gst_rate_ppm, true)?);
            }
        }
        ex_sum
    } else {
        instant_disc
    };
    ws.payment_offer = Some(PaymentOfferOutcome {
        promotion_id: p.id.clone(),
        quote_id: None,
        instant_discount_minor: instant_disc,
        cashback_minor: 0,
        mismatch_policy: p.payment_offer_mismatch_policy,
    });
    Ok(Some(build_applied_breakdown(
        agg,
        fx,
        instant_disc,
        ex_disc,
        0,
        false,
        &[],
    )))
}

pub fn finalize_bundle_outcome(
    agg: &PromotionAggregate,
    fx: &ResolvedFxParams,
    ws: &mut SpeculativeWorkspace<'_>,
    out: BundleCalcOutcome,
) -> Option<AppliedPromotionBreakdown> {
    let has_gifts = !out.gift_recommendations.is_empty();
    if out.total_payable_discount_minor <= 0 && !has_gifts {
        return None;
    }
    for (i, w) in ws.working.iter().enumerate() {
        if let Some(inc) = ws.inc_remaining.get_mut(i) {
            *inc = w.tax_inclusive_total_minor;
        }
    }
    let bd = build_applied_breakdown(
        agg,
        fx,
        out.total_payable_discount_minor,
        out.total_ex_tax_discount_minor,
        0,
        false,
        &out.line_deltas,
    );
    ws.line_deltas.extend(out.line_deltas);
    ws.gift_recommendations.extend(out.gift_recommendations);
    Some(bd)
}

pub fn build_applied_breakdown(
    agg: &PromotionAggregate,
    fx: &ResolvedFxParams,
    payable: i64,
    ex_tax: i64,
    cashback: i64,
    free_shipping: bool,
    _line_deltas: &[LineDiscountDelta],
) -> AppliedPromotionBreakdown {
    let p = &agg.promotion;
    let total_seller_cost = match p.cost_bearer {
        CostBearer::Seller => payable,
        CostBearer::Platform => 0,
        CostBearer::Shared => {
            let plat = Paise(payable)
                .mul_bps_half_up(u32::from(p.shared_platform_bps))
                .map(|v| v.0)
                .unwrap_or(0);
            payable.saturating_sub(plat)
        }
    };
    let total_platform_cost = payable.saturating_sub(total_seller_cost);
    AppliedPromotionBreakdown {
        promotion_id: p.id.clone(),
        code: p.code.clone(),
        lane: p.lane,
        is_tax_inclusive: p.is_tax_inclusive,
        payable_discount_minor: payable,
        ex_tax_discount_minor: ex_tax,
        cashback_minor: cashback,
        free_shipping_granted: free_shipping,
        fx_rate_ppm: fx.fx_rate_ppm,
        gst_breakdown: GstDiscountBreakdown {
            gst_mode: p.gst_discount_mode,
            pre_supply_hsn_discounts: Vec::<HsnGstDiscountShare>::new(),
            post_tax_cash_discount_minor: 0,
        },
        seller_attribution: SellerAttributionSummary {
            cost_bearer: p.cost_bearer,
            shared_platform_bps: p.shared_platform_bps,
            total_discount_minor: payable,
            seller_cost_minor: total_seller_cost,
            platform_cost_minor: total_platform_cost,
            seller_shares: Vec::<SellerShareAllocation>::new(),
        },
    }
}
