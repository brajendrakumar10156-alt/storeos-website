//! India GST Sec 15(3)(a)/(b) HSN bucket allocation, multi-seller `CostBearer` attribution,
//! and 2-level partial-return proration with zero over-refund.

use crate::engine_slabs::{extract_ex_tax_discount, largest_remainder_allocate};
use crate::errors::PromotionModuleError;
use crate::models::{CostBearer, GstDiscountMode};
use crate::models_eval::{
    GstDiscountBreakdown, HsnGstDiscountShare, LineDiscountDelta, LineReversalDelta,
    PromotionEvalResult, ReturnReversalAllocation, SellerAttributionSummary, SellerShareAllocation,
};
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput, ReturnItemQtyInput};
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::{BTreeMap, HashMap};
use storeos_kernel::types::{EngineError, Paise, PromotionId};

/// Computes Sec 15(3)(a) HSN-grouped pre-supply ex-tax discount shares OR Sec 15(3)(b)
/// post-supply cash discount total (empty HSN shares).
pub fn compute_gst_hsn_discounts(
    gst_mode: GstDiscountMode,
    line_adjustments: &[LineDiscountDelta],
    lines: &[PromotionLineInput],
    is_tax_inclusive_promo: bool,
) -> Result<GstDiscountBreakdown, EngineError> {
    if gst_mode == GstDiscountMode::PostSupplyCash153b {
        let cash_total = line_adjustments
            .iter()
            .fold(0_i64, |acc, a| acc.saturating_add(a.payable_discount_minor.max(0)));
        return Ok(GstDiscountBreakdown {
            gst_mode,
            pre_supply_hsn_discounts: Vec::new(),
            post_tax_cash_discount_minor: cash_total,
        });
    }

    let line_map: HashMap<&str, &PromotionLineInput> =
        lines.iter().map(|l| (l.line_id.as_str(), l)).collect();
    let mut by_hsn: BTreeMap<(String, i64), i64> = BTreeMap::new();

    for adj in line_adjustments {
        let line_opt = line_map.get(adj.line_id.as_str()).copied();
        let hsn = line_opt
            .and_then(|l| l.hsn_code.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("UNSPECIFIED")
            .to_string();
        let rate_ppm = line_opt.map_or(0, |l| l.gst_rate_ppm);

        let ex_amt = if is_tax_inclusive_promo
            && adj.payable_discount_minor > 0
            && adj.ex_tax_discount_minor >= adj.payable_discount_minor
            && rate_ppm > 0
        {
            extract_ex_tax_discount(adj.payable_discount_minor, rate_ppm, true)?
        } else {
            adj.ex_tax_discount_minor.max(0)
        };
        if ex_amt > 0 {
            let entry = by_hsn.entry((hsn, rate_ppm)).or_insert(0);
            *entry = entry.saturating_add(ex_amt);
        }
    }

    let pre_supply_hsn_discounts = by_hsn
        .into_iter()
        .map(|((hsn_code, gst_rate_ppm), discount_minor)| HsnGstDiscountShare {
            hsn_code,
            gst_rate_ppm,
            discount_minor,
        })
        .collect();

    Ok(GstDiscountBreakdown {
        gst_mode,
        pre_supply_hsn_discounts,
        post_tax_cash_discount_minor: 0,
    })
}

/// Computes exact `CostBearer` attribution across sellers using Largest-Remainder allocation
/// so seller + platform totals always sum strictly to `total_discount_minor` with zero drift.
pub fn attribute_seller_cost_bearer(
    cost_bearer: CostBearer,
    shared_platform_bps: u16,
    seller_lines: &[LineDiscountDelta],
) -> Result<SellerAttributionSummary, EngineError> {
    if shared_platform_bps > 10_000 {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_SHARED_PLATFORM_BPS",
            message: "shared_platform_bps cannot exceed 10000 (100%)".to_string(),
        }
        .into());
    }

    let mut by_seller: BTreeMap<String, i64> = BTreeMap::new();
    for ld in seller_lines {
        let amt = ld.payable_discount_minor.max(0);
        if amt <= 0 {
            continue;
        }
        let sid = ld
            .seller_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("PLATFORM_DEFAULT")
            .to_string();
        let entry = by_seller.entry(sid).or_insert(0);
        *entry = entry.saturating_add(amt);
    }

    let total_discount_minor: i64 = by_seller.values().fold(0_i64, |a, &b| a.saturating_add(b));
    let platform_cost_minor = match cost_bearer {
        CostBearer::Seller => 0,
        CostBearer::Platform => total_discount_minor,
        CostBearer::Shared => Paise(total_discount_minor)
            .mul_bps_half_up(u32::from(shared_platform_bps))?
            .0
            .min(total_discount_minor),
    };
    let seller_cost_minor = total_discount_minor.saturating_sub(platform_cost_minor);

    let seller_keys: Vec<String> = by_seller.keys().cloned().collect();
    let weights: Vec<i64> = by_seller.values().copied().collect();
    let plat_allocs = largest_remainder_allocate(platform_cost_minor, &weights)?;

    let mut seller_shares = Vec::with_capacity(seller_keys.len());
    for (idx, seller_id) in seller_keys.into_iter().enumerate() {
        let s_total = weights.get(idx).copied().unwrap_or(0);
        let p_cost = plat_allocs.get(idx).copied().unwrap_or(0).min(s_total);
        let s_cost = s_total.saturating_sub(p_cost);
        seller_shares.push(SellerShareAllocation {
            seller_id,
            total_discount_minor: s_total,
            seller_cost_minor: s_cost,
            platform_cost_minor: p_cost,
        });
    }

    Ok(SellerAttributionSummary {
        cost_bearer,
        shared_platform_bps,
        total_discount_minor,
        seller_cost_minor,
        platform_cost_minor,
        seller_shares,
    })
}

/// Computes exact 2-level partial return reversal across lines, sellers, and HSN GST buckets,
/// exhausting remaining reversible paise with zero over-refund.
pub fn prorate_return_reversal(
    claimed_line_shares: &[LineDiscountDelta],
    hsn_shares: &[HsnGstDiscountShare],
    cost_bearer: CostBearer,
    shared_platform_bps: u16,
    returned_items: &[ReturnItemQtyInput],
    already_reversed_minor: i64,
    total_claimed_minor: i64,
) -> Result<ReturnReversalAllocation, EngineError> {
    prorate_return_reversal_with_prior(
        claimed_line_shares,
        hsn_shares,
        cost_bearer,
        shared_platform_bps,
        returned_items,
        already_reversed_minor,
        total_claimed_minor,
        &HashMap::new(),
    )
}

/// Computes exact 2-level partial return reversal enforcing per-line prior reversal caps.
#[allow(clippy::too_many_arguments)]
pub fn prorate_return_reversal_with_prior(
    claimed_line_shares: &[LineDiscountDelta],
    hsn_shares: &[HsnGstDiscountShare],
    cost_bearer: CostBearer,
    shared_platform_bps: u16,
    returned_items: &[ReturnItemQtyInput],
    already_reversed_minor: i64,
    total_claimed_minor: i64,
    prior_line_reversed: &HashMap<(String, Option<String>), i64>,
) -> Result<ReturnReversalAllocation, EngineError> {
    if already_reversed_minor < 0 || total_claimed_minor < 0 {
        return Err(PromotionModuleError::Validation {
            code: "NEGATIVE_REVERSAL_AMOUNT",
            message: "Claimed and reversed amounts must be non-negative".to_string(),
        }
        .into());
    }
    for item in returned_items {
        if item.quantity < 0 {
            return Err(PromotionModuleError::Validation {
                code: "NEGATIVE_RETURN_QTY",
                message: "Returned quantity cannot be negative".to_string(),
            }
            .into());
        }
    }

    let remaining = total_claimed_minor.saturating_sub(already_reversed_minor).max(0);
    if remaining == 0 || returned_items.is_empty() || claimed_line_shares.is_empty() {
        return Ok(ReturnReversalAllocation {
            total_reversed_minor: 0,
            seller_reversed_minor: 0,
            platform_reversed_minor: 0,
            line_reversals: Vec::new(),
            hsn_gst_reversals: Vec::new(),
        });
    }

    let mut raw_per_claimed = Vec::with_capacity(claimed_line_shares.len());
    for claimed in claimed_line_shares {
        let orig_qty = claimed.discounted_qty.max(1);
        let ret_qty: i64 = returned_items
            .iter()
            .filter(|r| {
                r.line_id == claimed.line_id
                    && (r.seller_id.is_none() || r.seller_id == claimed.seller_id)
            })
            .fold(0_i64, |acc, r| acc.saturating_add(r.quantity))
            .min(orig_qty);
        let already_on_line = prior_line_reversed
            .get(&(claimed.line_id.clone(), claimed.seller_id.clone()))
            .copied()
            .unwrap_or(0)
            .max(0);
        let line_rem = claimed
            .payable_discount_minor
            .max(0)
            .saturating_sub(already_on_line);
        let raw = mul_frac_half_up(claimed.payable_discount_minor.max(0), ret_qty, orig_qty)?
            .min(line_rem);
        raw_per_claimed.push(raw);
    }

    let sum_raw: i64 = raw_per_claimed.iter().fold(0_i64, |a, &b| a.saturating_add(b));
    if sum_raw <= 0 {
        return Ok(ReturnReversalAllocation {
            total_reversed_minor: 0,
            seller_reversed_minor: 0,
            platform_reversed_minor: 0,
            line_reversals: Vec::new(),
            hsn_gst_reversals: Vec::new(),
        });
    }

    let target_total = sum_raw.min(remaining);
    let final_allocs = if sum_raw > target_total {
        largest_remainder_allocate(target_total, &raw_per_claimed)?
    } else {
        raw_per_claimed
    };

    let mut line_reversals = Vec::new();
    let mut temp_deltas = Vec::new();
    for (idx, claimed) in claimed_line_shares.iter().enumerate() {
        let rev_amt = final_allocs.get(idx).copied().unwrap_or(0);
        if rev_amt <= 0 {
            continue;
        }
        line_reversals.push(LineReversalDelta {
            line_id: claimed.line_id.clone(),
            seller_id: claimed.seller_id.clone(),
            reversed_discount_minor: rev_amt,
        });
        temp_deltas.push(LineDiscountDelta {
            line_id: claimed.line_id.clone(),
            seller_id: claimed.seller_id.clone(),
            promotion_id: claimed.promotion_id.clone(),
            payable_discount_minor: rev_amt,
            ex_tax_discount_minor: rev_amt,
            discounted_qty: claimed.discounted_qty,
            free_shipping_granted: false,
        });
    }

    let seller_summary =
        attribute_seller_cost_bearer(cost_bearer, shared_platform_bps, &temp_deltas)?;

    let mut hsn_gst_reversals = Vec::new();
    if !hsn_shares.is_empty() && total_claimed_minor > 0 {
        let hsn_weights: Vec<i64> = hsn_shares.iter().map(|h| h.discount_minor.max(0)).collect();
        let total_hsn: i64 = hsn_weights.iter().fold(0_i64, |a, &b| a.saturating_add(b));
        let target_hsn =
            mul_frac_half_up(total_hsn, target_total, total_claimed_minor)?.min(total_hsn);
        let hsn_allocs = largest_remainder_allocate(target_hsn, &hsn_weights)?;
        for (idx, h) in hsn_shares.iter().enumerate() {
            let d = hsn_allocs.get(idx).copied().unwrap_or(0);
            if d > 0 {
                hsn_gst_reversals.push(HsnGstDiscountShare {
                    hsn_code: h.hsn_code.clone(),
                    gst_rate_ppm: h.gst_rate_ppm,
                    discount_minor: d,
                });
            }
        }
    }

    Ok(ReturnReversalAllocation {
        total_reversed_minor: target_total,
        seller_reversed_minor: seller_summary.seller_cost_minor,
        platform_reversed_minor: seller_summary.platform_cost_minor,
        line_reversals,
        hsn_gst_reversals,
    })
}

/// Populates per-promotion and aggregated GST Sec 15(3) HSN buckets and seller splits on evaluation results.
pub fn enrich_result_gst_and_sellers(
    ctx: &PromotionEvalContext,
    res: &mut PromotionEvalResult,
) -> Result<(), EngineError> {
    let mut by_promo: HashMap<PromotionId, Vec<LineDiscountDelta>> = HashMap::new();
    for d in &res.line_deltas {
        by_promo
            .entry(d.promotion_id.clone())
            .or_default()
            .push(d.clone());
    }

    let mut merged_hsn: BTreeMap<(String, i64), i64> = BTreeMap::new();
    let mut post_tax_total = 0_i64;

    for bd in &mut res.applied_promotions {
        let Some(p_deltas) = by_promo.get(&bd.promotion_id) else {
            if bd.gst_breakdown.gst_mode == GstDiscountMode::PostSupplyCash153b {
                bd.gst_breakdown.post_tax_cash_discount_minor = bd.payable_discount_minor;
                post_tax_total = post_tax_total.saturating_add(bd.payable_discount_minor);
            }
            continue;
        };
        let gst = compute_gst_hsn_discounts(
            bd.gst_breakdown.gst_mode,
            p_deltas,
            &ctx.lines,
            bd.is_tax_inclusive,
        )?;
        for h in &gst.pre_supply_hsn_discounts {
            let e = merged_hsn
                .entry((h.hsn_code.clone(), h.gst_rate_ppm))
                .or_insert(0);
            *e = e.saturating_add(h.discount_minor);
        }
        post_tax_total = post_tax_total.saturating_add(gst.post_tax_cash_discount_minor);
        bd.gst_breakdown = gst;

        bd.seller_attribution = attribute_seller_cost_bearer(
            bd.seller_attribution.cost_bearer,
            bd.seller_attribution.shared_platform_bps,
            p_deltas,
        )?;
    }

    res.hsn_gst_discounts = merged_hsn
        .into_iter()
        .map(|((hsn_code, gst_rate_ppm), discount_minor)| HsnGstDiscountShare {
            hsn_code,
            gst_rate_ppm,
            discount_minor,
        })
        .collect();
    res.post_tax_cash_discount_minor = post_tax_total;
    Ok(())
}

fn mul_frac_half_up(base: i64, num: i64, den: i64) -> Result<i64, EngineError> {
    if base <= 0 || num <= 0 {
        return Ok(0);
    }
    if den <= 0 {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_FRACTION_DENOM",
            message: "Proration denominator must be positive".to_string(),
        }
        .into());
    }
    let val = Decimal::from(base)
        .checked_mul(Decimal::from(num))
        .ok_or(EngineError::MathOverflow)?
        .checked_div(Decimal::from(den))
        .ok_or(EngineError::MathOverflow)?
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    i64::try_from(val).map_err(|_| EngineError::MathOverflow)
}
