//! Allocation helpers: Largest-Remainder splitting, Mixed-Slab Shipping Tax (`PROPORTIONAL_SPLIT`),
//! Global Slab penny distribution, Cash interval rounding, & RecordedShare refund allocation.

use crate::engine_calc::{
    add_i64, compute_item_rate_lines, extract_net_from_inclusive, line_exemption_reason,
    mul_ppm_half_up, reason_for_rate, resolve_price_include, resolve_target_rates_or_default,
    round_decimal_half_up_i64,
};
use crate::engine_rules::RuleMatchTarget;
use crate::models::{
    ShippingTaxStrategy, TaxLineDto, TaxLineTargetKind, TaxRateDto, TaxRateRuleDto, TaxRegionDto,
};
use crate::models_gst::GstMode;
use crate::models_inputs::{
    CalculatedTaxLine, ShippingTaxableInput, TaxCalculationContext, TaxableLineInput,
};
use crate::validators::PPM_DENOM;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, HashMap};
use storeos_kernel::types::{EngineError, TaxRateId};

pub fn apportion_order_discount_minor(
    items: &[TaxableLineInput],
    order_discount_minor: i64,
) -> Result<Vec<i64>, EngineError> {
    if order_discount_minor <= 0 {
        return Ok(vec![0; items.len()]);
    }
    let weights: Vec<i64> = items
        .iter()
        .map(|it| {
            if !it.is_discountable || it.is_giftcard || it.quantity <= 0 {
                return Ok(0);
            }
            let gross = it
                .unit_price_minor
                .checked_mul(it.quantity)
                .ok_or(EngineError::MathOverflow)?;
            Ok(gross.saturating_sub(it.line_discount_minor.max(0)).max(0))
        })
        .collect::<Result<Vec<_>, EngineError>>()?;

    let total_w: i128 = weights.iter().map(|w| i128::from(*w)).sum();
    if total_w <= 0 {
        return Ok(vec![0; items.len()]);
    }
    let cap_target = i128::from(order_discount_minor).min(total_w);
    let capped_i64 = i64::try_from(cap_target).map_err(|_| EngineError::MathOverflow)?;
    largest_remainder_split(capped_i64, &weights)
}

pub fn largest_remainder_split(total_minor: i64, weights: &[i64]) -> Result<Vec<i64>, EngineError> {
    if weights.is_empty() || total_minor == 0 {
        return Ok(vec![0; weights.len()]);
    }
    let total_w: i128 = weights.iter().map(|w| i128::from((*w).max(0))).sum();
    if total_w <= 0 {
        return Ok(vec![0; weights.len()]);
    }
    let target = i128::from(total_minor);
    let mut allocs = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(usize, i128)> = Vec::with_capacity(weights.len());
    let mut sum_floor: i128 = 0;

    for (idx, &w) in weights.iter().enumerate() {
        let w_pos = i128::from(w.max(0));
        let num = target.checked_mul(w_pos).ok_or(EngineError::MathOverflow)?;
        let floor_val = num / total_w;
        let rem = num % total_w;
        sum_floor += floor_val;
        allocs.push(i64::try_from(floor_val).map_err(|_| EngineError::MathOverflow)?);
        remainders.push((idx, rem));
    }

    let mut leftover = target - sum_floor;
    remainders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (idx, rem) in remainders {
        if leftover <= 0 || rem == 0 {
            break;
        }
        if let Some(slot) = allocs.get_mut(idx) {
            *slot = add_i64(*slot, 1)?;
            leftover -= 1;
        }
    }
    Ok(allocs)
}

pub(crate) fn calculate_shipping_lines(
    ctx: &TaxCalculationContext,
    ship: &ShippingTaxableInput,
    regions: &[TaxRegionDto],
    rates: &[TaxRateDto],
    rules: &[TaxRateRuleDto],
    item_slabs: &BTreeMap<(i64, String, Option<TaxRateId>, String), i64>,
) -> Result<Vec<CalculatedTaxLine>, EngineError> {
    if ship.amount_minor == 0 {
        return Ok(Vec::new());
    }
    let ship_target = RuleMatchTarget {
        target_kind: TaxLineTargetKind::ShippingMethod,
        product_id: None,
        product_type_id: None,
        category_ids: Vec::new(),
        collection_ids: Vec::new(),
        tag_ids: Vec::new(),
        hsn_code: None,
        is_service: true,
        shipping_option_id: ship.shipping_option_id.clone(),
    };
    let explicit_rates = resolve_target_rates_or_default(regions, rates, rules, ctx, &ship_target);
    let inc = resolve_price_include(
        (ctx.shipping_strategy == ShippingTaxStrategy::FixedRateBps)
            .then(|| explicit_rates.first())
            .flatten(),
        ship.pref_is_tax_inclusive,
        ctx.india_gst_mode,
        &ctx.country_code,
        ctx.region_is_tax_inclusive,
    );

    if let Some(exempt_reason) = line_exemption_reason(ctx, &ship.shipping_method_id) {
        let stripped_net = if inc {
            stripped_shipping_net(ctx, ship, &explicit_rates, item_slabs)?
        } else {
            ship.amount_minor
        };
        return Ok(vec![CalculatedTaxLine {
            target_kind: TaxLineTargetKind::ShippingMethod,
            target_id: ship.shipping_method_id.clone(),
            tax_rate_id: explicit_rates.first().map(|r| r.id.clone()),
            provider_id: "tp_system".to_string(),
            code: "EXEMPT".to_string(),
            name: "Tax Exempt".to_string(),
            rate_ppm: 0,
            net_minor: stripped_net,
            tax_minor: 0,
            gross_minor: stripped_net,
            is_inclusive: false,
            taxability_reason: exempt_reason,
        }]);
    }

    let is_india_zero = ctx.country_code.eq_ignore_ascii_case("IN")
        && matches!(ctx.india_gst_mode, Some(GstMode::ZeroGst | GstMode::Composition));
    if is_india_zero {
        return Ok(Vec::new());
    }

    if ctx.shipping_strategy == ShippingTaxStrategy::ProportionalSplit && !item_slabs.is_empty() {
        let keys: Vec<&(i64, String, Option<TaxRateId>, String)> = item_slabs.keys().collect();
        let weights: Vec<i64> = item_slabs.values().copied().collect();
        let chunks = largest_remainder_split(ship.amount_minor, &weights)?;
        let mut out = Vec::with_capacity(keys.len());
        for (idx, &&(rate_ppm, ref code, ref rate_id, ref name)) in keys.iter().enumerate() {
            let chunk_amt = chunks.get(idx).copied().unwrap_or(0);
            if chunk_amt == 0 {
                continue;
            }
            let net = if inc {
                extract_net_from_inclusive(chunk_amt, rate_ppm)?
            } else {
                chunk_amt
            };
            let tax = if inc {
                chunk_amt.saturating_sub(net)
            } else {
                mul_ppm_half_up(net, rate_ppm)?
            };
            out.push(CalculatedTaxLine {
                target_kind: TaxLineTargetKind::ShippingMethod,
                target_id: ship.shipping_method_id.clone(),
                tax_rate_id: rate_id.clone(),
                provider_id: "tp_system".to_string(),
                code: code.clone(),
                name: name.clone(),
                rate_ppm,
                net_minor: net,
                tax_minor: tax,
                gross_minor: add_i64(net, tax)?,
                is_inclusive: inc,
                taxability_reason: reason_for_rate(rate_ppm),
            });
        }
        return Ok(out);
    }

    if !explicit_rates.is_empty() && ctx.shipping_strategy == ShippingTaxStrategy::FixedRateBps {
        return compute_item_rate_lines(
            TaxLineTargetKind::ShippingMethod,
            &ship.shipping_method_id,
            ship.amount_minor,
            1,
            inc,
            ctx.currency_decimal_digits,
            &explicit_rates,
        );
    }

    let chosen_ppm = choose_shipping_ppm(ctx.shipping_strategy, item_slabs);
    if chosen_ppm == 0 {
        return Ok(Vec::new());
    }
    let net = if inc {
        extract_net_from_inclusive(ship.amount_minor, chosen_ppm)?
    } else {
        ship.amount_minor
    };
    let tax = if inc {
        ship.amount_minor.saturating_sub(net)
    } else {
        mul_ppm_half_up(net, chosen_ppm)?
    };
    Ok(vec![CalculatedTaxLine {
        target_kind: TaxLineTargetKind::ShippingMethod,
        target_id: ship.shipping_method_id.clone(),
        tax_rate_id: None,
        provider_id: "tp_system".to_string(),
        code: "SHIP_TAX".to_string(),
        name: "Shipping Tax".to_string(),
        rate_ppm: chosen_ppm,
        net_minor: net,
        tax_minor: tax,
        gross_minor: add_i64(net, tax)?,
        is_inclusive: inc,
        taxability_reason: reason_for_rate(chosen_ppm),
    }])
}

fn choose_shipping_ppm(
    strategy: ShippingTaxStrategy,
    item_slabs: &BTreeMap<(i64, String, Option<TaxRateId>, String), i64>,
) -> i64 {
    match strategy {
        ShippingTaxStrategy::HighestItemRate | ShippingTaxStrategy::ProportionalSplit => {
            item_slabs.keys().map(|k| k.0).max().unwrap_or(0)
        }
        ShippingTaxStrategy::WeightedBlended => {
            let tot_net: i128 = item_slabs.values().map(|v| i128::from(*v)).sum();
            if tot_net <= 0 {
                return 0;
            }
            let weighted: i128 = item_slabs
                .iter()
                .map(|((r, _, _, _), &n)| i128::from(*r) * i128::from(n))
                .sum();
            i64::try_from((weighted + tot_net / 2) / tot_net).unwrap_or(0)
        }
        ShippingTaxStrategy::FixedRateBps => 0,
    }
}

fn stripped_shipping_net(
    ctx: &TaxCalculationContext,
    ship: &ShippingTaxableInput,
    explicit_rates: &[TaxRateDto],
    item_slabs: &BTreeMap<(i64, String, Option<TaxRateId>, String), i64>,
) -> Result<i64, EngineError> {
    if ctx.shipping_strategy == ShippingTaxStrategy::FixedRateBps && !explicit_rates.is_empty() {
        let refs: Vec<&TaxRateDto> = explicit_rates.iter().collect();
        return extract_inclusive_net_for_rates(ship.amount_minor, 1, &refs);
    }
    if ctx.shipping_strategy == ShippingTaxStrategy::ProportionalSplit && !item_slabs.is_empty() {
        let keys: Vec<&(i64, String, Option<TaxRateId>, String)> = item_slabs.keys().collect();
        let weights: Vec<i64> = item_slabs.values().copied().collect();
        let chunks = largest_remainder_split(ship.amount_minor, &weights)?;
        let mut net_sum = 0_i64;
        for (idx, &&(rate_ppm, _, _, _)) in keys.iter().enumerate() {
            let chunk = chunks.get(idx).copied().unwrap_or(0);
            net_sum = add_i64(net_sum, extract_net_from_inclusive(chunk, rate_ppm)?)?;
        }
        return Ok(net_sum);
    }
    let ppm = choose_shipping_ppm(ctx.shipping_strategy, item_slabs);
    extract_net_from_inclusive(ship.amount_minor, ppm)
}

pub(crate) fn extract_inclusive_net_for_rates(
    gross_minor: i64,
    quantity: i64,
    matched: &[&TaxRateDto],
) -> Result<i64, EngineError> {
    if gross_minor == 0 || matched.is_empty() {
        return Ok(gross_minor);
    }
    let qty_nonneg = quantity.max(0);
    let mut non_comp_ppm: i64 = 0;
    let mut fixed_non_comp: i64 = 0;
    for r in matched.iter().copied().filter(|r| !r.is_compound) {
        non_comp_ppm = add_i64(non_comp_ppm, add_i64(r.rate_ppm, r.cess_ppm)?)?;
        let r_fix = r.fixed_per_qty_minor.checked_mul(qty_nonneg).ok_or(EngineError::MathOverflow)?;
        fixed_non_comp = add_i64(fixed_non_comp, r_fix)?;
    }

    let ppm_dec = Decimal::from(PPM_DENOM);
    let mut factor = Decimal::ONE
        .checked_add(Decimal::from(non_comp_ppm) / ppm_dec)
        .ok_or(EngineError::MathOverflow)?;
    let mut const_offset = Decimal::from(fixed_non_comp);

    for r in matched.iter().copied().filter(|r| r.is_compound) {
        let eff_ppm = add_i64(r.rate_ppm, r.cess_ppm)?;
        let mult = Decimal::ONE
            .checked_add(Decimal::from(eff_ppm) / ppm_dec)
            .ok_or(EngineError::MathOverflow)?;
        let r_fix = r.fixed_per_qty_minor.checked_mul(qty_nonneg).ok_or(EngineError::MathOverflow)?;
        factor = factor.checked_mul(mult).ok_or(EngineError::MathOverflow)?;
        const_offset = const_offset
            .checked_mul(mult)
            .ok_or(EngineError::MathOverflow)?
            .checked_add(Decimal::from(r_fix))
            .ok_or(EngineError::MathOverflow)?;
    }

    if factor == Decimal::ONE && const_offset.is_zero() {
        return Ok(gross_minor);
    }
    let gross_dec = Decimal::from(gross_minor);
    if gross_dec <= const_offset {
        return Ok(0);
    }
    let q = (gross_dec - const_offset)
        .checked_div(factor)
        .ok_or(EngineError::MathOverflow)?;
    round_decimal_half_up_i64(q)
}

pub(crate) fn reconcile_global_slab_rounding(lines: &mut [CalculatedTaxLine]) -> Result<(), EngineError> {
    let mut by_slab: HashMap<(i64, String), Vec<usize>> = HashMap::new();
    for (idx, line) in lines.iter().enumerate() {
        if line.rate_ppm > 0 {
            by_slab
                .entry((line.rate_ppm, line.code.clone()))
                .or_default()
                .push(idx);
        }
    }
    for ((rate_ppm, _), idxs) in by_slab {
        let mut weights = Vec::with_capacity(idxs.len());
        let mut net_sum: i64 = 0;
        for &idx in &idxs {
            let n = lines.get(idx).map(|l| l.net_minor).unwrap_or(0);
            net_sum = add_i64(net_sum, n)?;
            weights.push(n);
        }
        let target_tax = mul_ppm_half_up(net_sum, rate_ppm)?;
        let distributed = largest_remainder_split(target_tax, &weights)?;
        for (pos, &idx) in idxs.iter().enumerate() {
            if let Some(slot) = lines.get_mut(idx) {
                let new_tax = distributed.get(pos).copied().unwrap_or(slot.tax_minor);
                slot.tax_minor = new_tax;
                slot.gross_minor = add_i64(slot.net_minor, new_tax)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn apply_cash_interval_rounding(amount: i64, interval: i64) -> Result<(i64, i64), EngineError> {
    if interval <= 1 {
        return Ok((amount, 0));
    }
    let half = interval / 2;
    let rounded = if amount >= 0 {
        ((amount + half) / interval) * interval
    } else {
        ((amount - half) / interval) * interval
    };
    let round_off = rounded.checked_sub(amount).ok_or(EngineError::MathOverflow)?;
    Ok((rounded, round_off))
}

/// Allocates immutable credit-note tax amounts from persisted `TaxLineDto` snapshots,
/// strictly capped by `original.amount_minor - already_credited_minor`.
pub fn allocate_recorded_share_credits(
    original_lines: &[TaxLineDto],
    numerator_minor: i64,
    denominator_minor: i64,
    already_credited_by_line: &HashMap<String, i64>,
) -> Result<Vec<(String, i64)>, EngineError> {
    if denominator_minor <= 0 || numerator_minor <= 0 || original_lines.is_empty() {
        return Err(EngineError::Validation {
            code: "INVALID_CREDIT_PROPORTION",
            message: "Credit share numerator and denominator must be positive".to_string(),
        });
    }
    let ratio_num = numerator_minor.min(denominator_minor);
    let mut caps = Vec::with_capacity(original_lines.len());
    let mut raw_targets = Vec::with_capacity(original_lines.len());

    for line in original_lines {
        let already = already_credited_by_line
            .get(line.id.as_str())
            .copied()
            .unwrap_or(0)
            .max(0);
        let remaining = line.amount_minor.saturating_sub(already).max(0);
        caps.push(remaining);
        let scaled = i128::from(remaining) * i128::from(ratio_num);
        let floored = i64::try_from(scaled / i128::from(denominator_minor))
            .map_err(|_| EngineError::MathOverflow)?;
        let rem = scaled % i128::from(denominator_minor);
        raw_targets.push((floored.min(remaining), rem));
    }

    let max_remaining: i64 = caps.iter().sum();
    let total_remaining = i128::from(max_remaining);
    let target_sum = i64::try_from(
        (total_remaining * i128::from(ratio_num) + i128::from(denominator_minor / 2))
            / i128::from(denominator_minor),
    )
    .map_err(|_| EngineError::MathOverflow)?;
    let bounded_sum = target_sum.min(max_remaining);

    let current_sum: i64 = raw_targets.iter().map(|t| t.0).sum();
    let mut delta = bounded_sum.saturating_sub(current_sum);
    let mut order: Vec<(usize, i128)> = raw_targets
        .iter()
        .enumerate()
        .map(|(i, (_, rem))| (i, *rem))
        .collect();
    order.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut result_amts: Vec<i64> = raw_targets.into_iter().map(|t| t.0).collect();
    for (idx, _) in order {
        if delta <= 0 {
            break;
        }
        let cap = caps.get(idx).copied().unwrap_or(0);
        if let Some(slot) = result_amts.get_mut(idx)
            && *slot < cap
        {
            *slot += 1;
            delta -= 1;
        }
    }

    Ok(original_lines
        .iter()
        .enumerate()
        .map(|(idx, line)| {
            (
                line.id.as_str().to_string(),
                result_amts.get(idx).copied().unwrap_or(0),
            )
        })
        .collect())
}
