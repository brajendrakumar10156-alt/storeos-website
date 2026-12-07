//! Tiered slab evaluation (`Rate`, `PercentBps`, `FixedMinor`, `is_recursive` freebies),
//! tax-inclusive `rust_decimal` extraction, largest-remainder allocation, and stock-aware `AutoGift`.

use crate::engine_bundles::BundleCalcOutcome;
use crate::engine_rules::{is_line_eligible_for_promo, EvalWorkingLine};
use crate::models::{PromotionAggregate, PromotionTierSlabDto, SlabCalcKind, SlabKind};
use crate::models_eval::{GiftLineRecommendation, LineDiscountDelta};
use crate::models_inputs::PromotionEvalContext;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::HashMap;
use storeos_currency::FxExchangeTable;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};

/// Distributes `total` minor units strictly across `weights` using largest-remainder allocation.
pub fn largest_remainder_allocate(total: i64, weights: &[i64]) -> Result<Vec<i64>, EngineError> {
    if weights.is_empty() || total <= 0 {
        return Ok(vec![0; weights.len()]);
    }
    let total_w: i128 = weights.iter().map(|w| i128::from((*w).max(0))).sum();
    if total_w <= 0 {
        return Ok(vec![0; weights.len()]);
    }
    let capped_total = i128::from(total).min(total_w);
    let mut base: Vec<i64> = Vec::with_capacity(weights.len());
    let mut rems: Vec<(usize, i128)> = Vec::with_capacity(weights.len());
    let mut sum_base: i128 = 0;

    for (idx, &w) in weights.iter().enumerate() {
        let wi = i128::from(w.max(0));
        let num = capped_total.checked_mul(wi).ok_or(EngineError::MathOverflow)?;
        let q = num / total_w;
        let rem = num % total_w;
        let q_i64 = i64::try_from(q).map_err(|_| EngineError::MathOverflow)?;
        base.push(q_i64);
        rems.push((idx, rem));
        sum_base = sum_base.saturating_add(q);
    }

    let mut leftover = capped_total.saturating_sub(sum_base);
    rems.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (idx, _) in rems {
        if leftover <= 0 {
            break;
        }
        if let Some(slot) = base.get_mut(idx) {
            *slot = slot.saturating_add(1);
            leftover -= 1;
        }
    }
    Ok(base)
}

/// Converts a discount evaluated on MRP-inclusive price into its ex-GST component via `rust_decimal`.
pub fn extract_ex_tax_discount(
    payable_discount_minor: i64,
    gst_rate_ppm: i64,
    is_tax_inclusive: bool,
) -> Result<i64, EngineError> {
    if payable_discount_minor <= 0 {
        return Ok(0);
    }
    if !is_tax_inclusive || gst_rate_ppm <= 0 {
        return Ok(payable_discount_minor);
    }
    let disc = Decimal::from(payable_discount_minor);
    let denom = Decimal::from(1_000_000_i64 + gst_rate_ppm);
    let ex = disc
        .checked_mul(Decimal::from(1_000_000_i64))
        .and_then(|v| v.checked_div(denom))
        .ok_or(EngineError::MathOverflow)?
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    i64::try_from(ex).map_err(|_| EngineError::MathOverflow)
}

/// Applies `raw_disc` on `w` (ex-tax or tax-inclusive basis) and returns `(payable_disc, ex_tax_disc)`.
/// Synchronizes BOTH `w.running_total_minor` and `w.tax_inclusive_total_minor` cleanly across stacked lanes.
pub fn apply_line_deduction(
    w: &mut EvalWorkingLine<'_>,
    raw_disc: i64,
    is_tax_inclusive: bool,
) -> Result<(i64, i64), EngineError> {
    if raw_disc <= 0 {
        return Ok((0, 0));
    }
    if is_tax_inclusive {
        let disc = raw_disc.min(w.tax_inclusive_total_minor).max(0);
        if disc <= 0 {
            return Ok((0, 0));
        }
        let ex = extract_ex_tax_discount(disc, w.input.gst_rate_ppm, true)?
            .min(w.running_total_minor);
        w.running_total_minor = w.running_total_minor.saturating_sub(ex).max(0);
        w.tax_inclusive_total_minor = w.tax_inclusive_total_minor.saturating_sub(disc).max(0);
        Ok((disc, ex))
    } else {
        let disc = raw_disc.min(w.running_total_minor).max(0);
        if disc <= 0 {
            return Ok((0, 0));
        }
        let gross_dec = if w.input.tax_inclusive_unit_minor.is_some() && w.input.gst_rate_ppm > 0 {
            let factor = Decimal::from(1_000_000_i64 + w.input.gst_rate_ppm);
            let num = Decimal::from(disc)
                .checked_mul(factor)
                .and_then(|v| v.checked_div(Decimal::from(1_000_000_i64)))
                .ok_or(EngineError::MathOverflow)?
                .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
            i64::try_from(num).map_err(|_| EngineError::MathOverflow)?
        } else {
            disc
        };
        w.running_total_minor = w.running_total_minor.saturating_sub(disc).max(0);
        w.tax_inclusive_total_minor = w
            .tax_inclusive_total_minor
            .saturating_sub(gross_dec.min(w.tax_inclusive_total_minor))
            .max(0);
        Ok((disc, disc))
    }
}

fn convert_slab_minor(
    slab_curr: Option<&str>,
    dst_curr: CurrencyCode,
    allow_fx: bool,
    fx_table: Option<&FxExchangeTable>,
    now_ms: i64,
    val: i64,
) -> Option<i64> {
    let Some(raw_c) = slab_curr else {
        return Some(val);
    };
    if raw_c.eq_ignore_ascii_case(dst_curr.as_str()) {
        return Some(val);
    }
    if !allow_fx {
        return None;
    }
    let src = CurrencyCode::parse(raw_c).ok()?;
    let table = fx_table?;
    table.convert_minor(src, dst_curr, val, now_ms).ok().map(|o| o.converted_minor)
}

pub fn apply_tiered_slab_promo(
    ctx: &PromotionEvalContext,
    agg: &PromotionAggregate,
    working: &mut [EvalWorkingLine<'_>],
    avail_stock: &HashMap<String, i64>,
) -> Result<BundleCalcOutcome, EngineError> {
    let p = &agg.promotion;
    let fx_table = ctx.fx_snapshot.as_ref().map(|s| s.to_fx_table());
    let eligible_indices: Vec<usize> = working
        .iter()
        .enumerate()
        .filter(|(_, w)| is_line_eligible_for_promo(p, w.input))
        .map(|(i, _)| i)
        .collect();
    if eligible_indices.is_empty() {
        return Ok(BundleCalcOutcome::default());
    }

    let qty_metric: i64 = eligible_indices
        .iter()
        .filter_map(|&i| working.get(i))
        .map(|w| w.input.quantity)
        .sum();
    let amt_metric: i64 = eligible_indices
        .iter()
        .filter_map(|&i| working.get(i))
        .map(|w| {
            if p.is_tax_inclusive {
                w.tax_inclusive_total_minor
            } else {
                w.running_total_minor
            }
        })
        .sum();

    struct MatchedSlab<'a> {
        slab: &'a PromotionTierSlabDto,
        min_val: i64,
        over_val: i64,
        step_val: i64,
        eff_value: i64,
    }
    let chosen: Option<MatchedSlab<'_>> = agg
        .tier_slabs
        .iter()
        .filter_map(|s| {
            let conv = |v| {
                if s.slab_kind == SlabKind::Amount {
                    convert_slab_minor(
                        s.currency_code.as_deref(),
                        ctx.currency_code,
                        p.allow_fx_conversion,
                        fx_table.as_ref(),
                        ctx.eval_time_ms,
                        v,
                    )
                } else {
                    convert_slab_minor(
                        s.currency_code.as_deref(),
                        ctx.currency_code,
                        p.allow_fx_conversion,
                        fx_table.as_ref(),
                        ctx.eval_time_ms,
                        0,
                    )
                    .map(|_| v)
                }
            };
            let min_v = conv(s.min_val)?;
            let max_v = match s.max_val {
                Some(mx) => Some(conv(mx)?),
                None => None,
            };
            let m = if s.slab_kind == SlabKind::Quantity {
                qty_metric
            } else {
                amt_metric
            };
            if m < min_v || max_v.is_some_and(|mx| m >= mx) {
                return None;
            }
            let over_v = conv(s.apply_recursion_over)?;
            let step_v = conv(s.recurse_every_qty)?;
            let val_v = if matches!(s.calc_kind, SlabCalcKind::Rate | SlabCalcKind::FixedMinor) {
                convert_slab_minor(
                    s.currency_code.as_deref(),
                    ctx.currency_code,
                    p.allow_fx_conversion,
                    fx_table.as_ref(),
                    ctx.eval_time_ms,
                    s.value,
                )?
            } else {
                s.value
            };
            Some(MatchedSlab {
                slab: s,
                min_val: min_v,
                over_val: over_v,
                step_val: step_v,
                eff_value: val_v,
            })
        })
        .max_by_key(|ms| (ms.min_val, ms.slab.sort_order));

    let Some(ms) = chosen else {
        return Ok(BundleCalcOutcome::default());
    };
    let slab = ms.slab;

    if slab.calc_kind == SlabCalcKind::FreeQty {
        let Some(var_id) = &slab.free_variant_id else {
            return Ok(BundleCalcOutcome::default());
        };
        let metric = if slab.slab_kind == SlabKind::Quantity {
            qty_metric
        } else {
            amt_metric
        };
        let free_qty = if slab.is_recursive && ms.step_val > 0 {
            let eff = metric.saturating_sub(ms.over_val);
            if eff <= 0 {
                0
            } else {
                let mut g = (eff / ms.step_val).saturating_mul(ms.eff_value.max(0));
                if ms.over_val == ms.min_val {
                    g = g.saturating_add(ms.eff_value.max(0));
                }
                g
            }
        } else {
            ms.eff_value.max(0)
        };
        if free_qty <= 0 {
            return Ok(BundleCalcOutcome::default());
        }
        let stock = avail_stock.get(var_id).copied().unwrap_or(0).max(0);
        if stock <= 0 {
            return Ok(BundleCalcOutcome::default());
        }
        let granted = free_qty.min(stock);
        return Ok(BundleCalcOutcome {
            line_deltas: Vec::new(),
            gift_recommendations: vec![GiftLineRecommendation {
                promotion_id: p.id.clone(),
                variant_id: var_id.clone(),
                requested_qty: free_qty,
                granted_qty: granted,
            }],
            total_payable_discount_minor: 0,
            total_ex_tax_discount_minor: 0,
        });
    }

    let mut deltas = Vec::new();
    let mut total_pay = 0_i64;
    let mut total_ex = 0_i64;

    match slab.calc_kind {
        SlabCalcKind::Rate => {
            for &idx in &eligible_indices {
                let Some(w) = working.get_mut(idx) else {
                    continue;
                };
                if w.input.quantity <= 0 {
                    continue;
                }
                let unit = if p.is_tax_inclusive {
                    w.tax_inclusive_total_minor / w.input.quantity
                } else {
                    w.running_total_minor / w.input.quantity
                };
                if unit > ms.eff_value {
                    let raw = unit.saturating_sub(ms.eff_value).saturating_mul(w.input.quantity);
                    let (disc, ex) = apply_line_deduction(w, raw, p.is_tax_inclusive)?;
                    if disc > 0 {
                        total_pay = total_pay.saturating_add(disc);
                        total_ex = total_ex.saturating_add(ex);
                        deltas.push(LineDiscountDelta {
                            line_id: w.input.line_id.clone(),
                            seller_id: w.input.seller_id.clone(),
                            promotion_id: p.id.clone(),
                            payable_discount_minor: disc,
                            ex_tax_discount_minor: ex,
                            discounted_qty: w.input.quantity,
                            free_shipping_granted: false,
                        });
                    }
                }
            }
        }
        SlabCalcKind::PercentBps => {
            let bps = u32::try_from(ms.eff_value.clamp(0, 10_000)).unwrap_or(0);
            for &idx in &eligible_indices {
                let Some(w) = working.get_mut(idx) else {
                    continue;
                };
                let base = if p.is_tax_inclusive {
                    w.tax_inclusive_total_minor
                } else {
                    w.running_total_minor
                };
                let raw = Paise(base).mul_bps_half_up(bps)?.0;
                let (disc, ex) = apply_line_deduction(w, raw, p.is_tax_inclusive)?;
                if disc > 0 {
                    total_pay = total_pay.saturating_add(disc);
                    total_ex = total_ex.saturating_add(ex);
                    deltas.push(LineDiscountDelta {
                        line_id: w.input.line_id.clone(),
                        seller_id: w.input.seller_id.clone(),
                        promotion_id: p.id.clone(),
                        payable_discount_minor: disc,
                        ex_tax_discount_minor: ex,
                        discounted_qty: w.input.quantity,
                        free_shipping_granted: false,
                    });
                }
            }
        }
        SlabCalcKind::FixedMinor => {
            let weights: Vec<i64> = eligible_indices
                .iter()
                .filter_map(|&i| {
                    working.get(i).map(|w| {
                        if p.is_tax_inclusive {
                            w.tax_inclusive_total_minor
                        } else {
                            w.running_total_minor
                        }
                    })
                })
                .collect();
            let allocs = largest_remainder_allocate(ms.eff_value.max(0), &weights)?;
            for (pos, &idx) in eligible_indices.iter().enumerate() {
                let raw = allocs.get(pos).copied().unwrap_or(0);
                if raw > 0
                    && let Some(w) = working.get_mut(idx)
                {
                    let (disc, ex) = apply_line_deduction(w, raw, p.is_tax_inclusive)?;
                    if disc > 0 {
                        total_pay = total_pay.saturating_add(disc);
                        total_ex = total_ex.saturating_add(ex);
                        deltas.push(LineDiscountDelta {
                            line_id: w.input.line_id.clone(),
                            seller_id: w.input.seller_id.clone(),
                            promotion_id: p.id.clone(),
                            payable_discount_minor: disc,
                            ex_tax_discount_minor: ex,
                            discounted_qty: w.input.quantity,
                            free_shipping_granted: false,
                        });
                    }
                }
            }
        }
        SlabCalcKind::FreeQty => {}
    }

    Ok(BundleCalcOutcome {
        line_deltas: deltas,
        gift_recommendations: Vec::new(),
        total_payable_discount_minor: total_pay,
        total_ex_tax_discount_minor: total_ex,
    })
}

pub fn build_auto_gift_recommendation(
    agg: &PromotionAggregate,
    working: &[EvalWorkingLine<'_>],
    avail_stock: &HashMap<String, i64>,
) -> Option<GiftLineRecommendation> {
    if working.is_empty() {
        return None;
    }
    let am = agg.app_method.as_ref()?;
    let var_id = am.gift_variant_id.as_ref()?;
    if am.gift_qty <= 0 {
        return None;
    }
    let stock = avail_stock.get(var_id).copied().unwrap_or(0).max(0);
    if stock <= 0 {
        return None;
    }
    Some(GiftLineRecommendation {
        promotion_id: agg.promotion.id.clone(),
        variant_id: var_id.clone(),
        requested_qty: am.gift_qty,
        granted_qty: am.gift_qty.min(stock),
    })
}
