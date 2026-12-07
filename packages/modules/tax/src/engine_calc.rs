//! Precision fixed-decimal tax calculation, 4-tier price-include resolution,
//! and verified exemption stripping (`storeos-tax`).

pub use crate::engine_calc_alloc::{
    allocate_recorded_share_credits, apportion_order_discount_minor, largest_remainder_split,
};
use crate::engine_calc_alloc::{
    apply_cash_interval_rounding, calculate_shipping_lines, extract_inclusive_net_for_rates,
    reconcile_global_slab_rounding,
};
use crate::engine_rules::{resolve_matching_regions, resolve_rates_for_target, RuleMatchTarget};
use crate::models::{
    RoundingMode, TaxLineTargetKind, TaxRateDto, TaxRateRuleDto, TaxRegionDto, TaxScope,
    TaxabilityReason,
};
use crate::models_gst::{ExemptionStatus, GstMode, TaxExemptionCertDto};
use crate::models_inputs::{
    CalculatedTaxLine, CalculatedTaxSummary, ShippingTaxableInput, TaxCalculationContext,
    TaxableLineInput,
};
use crate::validators::PPM_DENOM;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;
use storeos_kernel::types::{EngineError, Paise, TaxRateId};

pub(crate) fn add_i64(a: i64, b: i64) -> Result<i64, EngineError> {
    a.checked_add(b).ok_or(EngineError::MathOverflow)
}

/// 4-tier inclusion resolution fixing B2B exclusive mode on tax-inclusive regional seeds:
/// 1) Rate override -> 2) Line pref -> 3) India GstMode -> 4) Region fallback.
pub fn resolve_price_include(
    rate: Option<&TaxRateDto>,
    line_pref_override: Option<bool>,
    india_gst_mode: Option<GstMode>,
    country_code: &str,
    region_is_tax_inclusive: bool,
) -> bool {
    if let Some(ov) = rate.and_then(|r| r.price_include_override) {
        return ov;
    }
    if let Some(pref) = line_pref_override {
        return pref;
    }
    if country_code.eq_ignore_ascii_case("IN")
        && let Some(mode) = india_gst_mode
    {
        return match mode {
            GstMode::MrpInclusive => true,
            GstMode::ExclusiveB2B | GstMode::ZeroGst | GstMode::Composition => false,
        };
    }
    region_is_tax_inclusive
}

pub fn round_decimal_half_up_i64(val: Decimal) -> Result<i64, EngineError> {
    let rounded = val.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let i = i64::try_from(rounded.mantissa()).map_err(|_| EngineError::MathOverflow)?;
    let _ = Paise(i).validate_d1_safe()?;
    Ok(i)
}

pub fn mul_ppm_half_up(base_minor: i64, rate_ppm: i64) -> Result<i64, EngineError> {
    if base_minor == 0 || rate_ppm == 0 {
        return Ok(0);
    }
    let num = Decimal::from(base_minor)
        .checked_mul(Decimal::from(rate_ppm))
        .ok_or(EngineError::MathOverflow)?;
    let q = num
        .checked_div(Decimal::from(PPM_DENOM))
        .ok_or(EngineError::MathOverflow)?;
    round_decimal_half_up_i64(q)
}

pub fn extract_net_from_inclusive(gross_minor: i64, sum_rate_ppm: i64) -> Result<i64, EngineError> {
    if gross_minor == 0 || sum_rate_ppm == 0 {
        return Ok(gross_minor);
    }
    let denom = add_i64(PPM_DENOM, sum_rate_ppm)?;
    let num = Decimal::from(gross_minor)
        .checked_mul(Decimal::from(PPM_DENOM))
        .ok_or(EngineError::MathOverflow)?;
    let q = num
        .checked_div(Decimal::from(denom))
        .ok_or(EngineError::MathOverflow)?;
    round_decimal_half_up_i64(q)
}

pub(crate) fn line_exemption_reason(ctx: &TaxCalculationContext, line_id: &str) -> Option<TaxabilityReason> {
    if ctx.is_buyer_exempt {
        return Some(TaxabilityReason::CustomerExempt);
    }
    for cert in &ctx.active_exemption_certs {
        if !cert_active_for_ctx(cert, ctx) {
            continue;
        }
        if cert.item_overrides.is_empty() {
            return Some(TaxabilityReason::CustomerExempt);
        }
        for ov in &cert.item_overrides {
            if ov.item_id == line_id {
                return ov.is_exempt.then_some(TaxabilityReason::CustomerExempt);
            }
        }
    }
    None
}

fn cert_active_for_ctx(cert: &TaxExemptionCertDto, ctx: &TaxCalculationContext) -> bool {
    if cert.status != ExemptionStatus::Verified
        || !cert.country_code.eq_ignore_ascii_case(&ctx.country_code)
    {
        return false;
    }
    if cert.valid_from_ms > ctx.tax_date_ms
        || cert.expires_at_ms.is_some_and(|exp| ctx.tax_date_ms >= exp)
    {
        return false;
    }
    match (&cert.state_code, &ctx.province_code) {
        (None, _) => true,
        (Some(cs), Some(ts)) => cs.eq_ignore_ascii_case(ts),
        (Some(_), None) => false,
    }
}

pub fn calculate_tax_summary(
    ctx: &TaxCalculationContext,
    items: &[TaxableLineInput],
    shipping: &[ShippingTaxableInput],
    regions: &[TaxRegionDto],
    rates: &[TaxRateDto],
    rules: &[TaxRateRuleDto],
) -> Result<CalculatedTaxSummary, EngineError> {
    if !ctx.force_tax_calculation && !ctx.automatic_taxes {
        return Ok(CalculatedTaxSummary {
            preserve_existing_manual_only: true,
            ..Default::default()
        });
    }

    let order_promos = apportion_order_discount_minor(items, ctx.order_discount_minor)?;
    let mut tax_lines = Vec::new();
    let mut net_total_minor: i64 = 0;
    let mut non_exempt_slabs: BTreeMap<(i64, String, Option<TaxRateId>, String), i64> = BTreeMap::new();

    for (idx, item) in items.iter().enumerate() {
        if item.quantity < 0 || item.unit_price_minor < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_TAXABLE_LINE",
                message: format!("Negative price or qty on line '{}'", item.line_id),
            });
        }
        let gross_line = item
            .unit_price_minor
            .checked_mul(item.quantity)
            .ok_or(EngineError::MathOverflow)?;
        let promo = order_promos.get(idx).copied().unwrap_or(0);
        let after_disc = gross_line
            .saturating_sub(item.line_discount_minor.max(0))
            .saturating_sub(promo)
            .max(0);

        if item.is_giftcard {
            net_total_minor = add_i64(net_total_minor, after_disc)?;
            continue;
        }

        let target = RuleMatchTarget {
            target_kind: TaxLineTargetKind::LineItem,
            product_id: item.product_id.clone(),
            product_type_id: item.product_type_id.clone(),
            category_ids: item.category_ids.clone(),
            collection_ids: item.collection_ids.clone(),
            tag_ids: item.tag_ids.clone(),
            hsn_code: item.hsn_code.clone(),
            is_service: item.is_service,
            shipping_option_id: None,
        };
        let matched = resolve_target_rates_or_default(regions, rates, rules, ctx, &target);
        let inc = resolve_price_include(
            matched.first(),
            item.pref_is_tax_inclusive,
            ctx.india_gst_mode,
            &ctx.country_code,
            ctx.region_is_tax_inclusive,
        );

        if let Some(exempt_reason) = line_exemption_reason(ctx, &item.line_id) {
            let ordered_refs: Vec<&TaxRateDto> = matched.iter().collect();
            let stripped_net = if inc && !ordered_refs.is_empty() {
                extract_inclusive_net_for_rates(after_disc, item.quantity, &ordered_refs)?
            } else {
                after_disc
            };
            net_total_minor = add_i64(net_total_minor, stripped_net)?;
            tax_lines.push(CalculatedTaxLine {
                target_kind: TaxLineTargetKind::LineItem,
                target_id: item.line_id.clone(),
                tax_rate_id: matched.first().map(|r| r.id.clone()),
                provider_id: "tp_system".to_string(),
                code: "EXEMPT".to_string(),
                name: "Tax Exempt".to_string(),
                rate_ppm: 0,
                net_minor: stripped_net,
                tax_minor: 0,
                gross_minor: stripped_net,
                is_inclusive: false,
                taxability_reason: exempt_reason,
            });
            continue;
        }

        let is_india_zero = ctx.country_code.eq_ignore_ascii_case("IN")
            && matches!(ctx.india_gst_mode, Some(GstMode::ZeroGst | GstMode::Composition));
        if is_india_zero || matched.is_empty() {
            net_total_minor = add_i64(net_total_minor, after_disc)?;
            continue;
        }

        let item_lines = compute_item_rate_lines(
            TaxLineTargetKind::LineItem,
            &item.line_id,
            after_disc,
            item.quantity,
            inc,
            ctx.currency_decimal_digits,
            &matched,
        )?;
        let item_net = item_lines.first().map(|l| l.net_minor).unwrap_or(after_disc);
        net_total_minor = add_i64(net_total_minor, item_net)?;
        for tl in item_lines {
            if tl.rate_ppm > 0 {
                let key = (tl.rate_ppm, tl.code.clone(), tl.tax_rate_id.clone(), tl.name.clone());
                *non_exempt_slabs.entry(key).or_insert(0) += tl.net_minor;
            }
            tax_lines.push(tl);
        }
    }

    for ship in shipping {
        if ship.amount_minor < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_SHIPPING_AMOUNT",
                message: "Shipping amount cannot be negative".to_string(),
            });
        }
        let ship_lines = calculate_shipping_lines(ctx, ship, regions, rates, rules, &non_exempt_slabs)?;
        if ship_lines.is_empty() {
            net_total_minor = add_i64(net_total_minor, ship.amount_minor)?;
        } else {
            let ship_net: i64 = ship_lines.iter().map(|s| s.net_minor).sum();
            net_total_minor = add_i64(net_total_minor, ship_net)?;
        }
        tax_lines.extend(ship_lines);
    }

    if ctx.rounding_mode == RoundingMode::GlobalSlab {
        reconcile_global_slab_rounding(&mut tax_lines)?;
    }

    let tax_total_minor: i64 = tax_lines.iter().map(|l| l.tax_minor).sum();
    let raw_grand = add_i64(net_total_minor, tax_total_minor)?;
    let (grand_total_minor, round_off_minor) =
        apply_cash_interval_rounding(raw_grand, ctx.cash_rounding_interval_minor)?;

    Ok(CalculatedTaxSummary {
        preserve_existing_manual_only: false,
        tax_lines,
        net_total_minor,
        tax_total_minor,
        round_off_minor,
        grand_total_minor,
    })
}

pub(crate) fn resolve_target_rates_or_default(
    regions: &[TaxRegionDto],
    rates: &[TaxRateDto],
    rules: &[TaxRateRuleDto],
    ctx: &TaxCalculationContext,
    target: &RuleMatchTarget,
) -> Vec<TaxRateDto> {
    let direct = resolve_rates_for_target(regions, rates, rules, ctx, target);
    if !direct.is_empty() {
        return direct;
    }
    let matched_regs = resolve_matching_regions(regions, ctx);
    if let Some((_, best_reg)) = matched_regs
        .into_iter()
        .filter(|(_, r)| r.default_tax_rate_ppm > 0)
        .max_by_key(|(geo, _)| *geo)
    {
        return vec![TaxRateDto {
            id: TaxRateId::new(),
            shop_id: ctx.shop_id.clone(),
            tax_region_id: best_reg.id.clone(),
            name: "Region Default Tax".to_string(),
            code: "REGION_DEFAULT".to_string(),
            rate_ppm: best_reg.default_tax_rate_ppm,
            cess_ppm: 0,
            fixed_per_qty_minor: 0,
            tax_scope: TaxScope::All,
            is_default: true,
            is_combinable: best_reg.default_combinable,
            is_compound: false,
            price_include_override: None,
            customer_group_id: None,
            effective_from_ms: None,
            expires_at_ms: None,
            metadata: Default::default(),
            created_by: None,
            version: 1,
            created_at_ms: ctx.tax_date_ms,
            updated_at_ms: ctx.tax_date_ms,
            deleted_at_ms: None,
        }];
    }
    Vec::new()
}

pub(crate) fn compute_item_rate_lines(
    target_kind: TaxLineTargetKind,
    target_id: &str,
    amount_minor: i64,
    quantity: i64,
    is_inclusive: bool,
    _decimal_digits: u8,
    matched: &[TaxRateDto],
) -> Result<Vec<CalculatedTaxLine>, EngineError> {
    let mut ordered: Vec<&TaxRateDto> = matched.iter().filter(|r| !r.is_compound).collect();
    ordered.extend(matched.iter().filter(|r| r.is_compound));

    let qty_nonneg = quantity.max(0);
    let net_minor = if is_inclusive {
        extract_inclusive_net_for_rates(amount_minor, qty_nonneg, &ordered)?
    } else {
        amount_minor
    };

    let mut out = Vec::with_capacity(ordered.len());
    let mut non_comp_tax_sum: i64 = 0;
    let mut comp_running_base: Option<i64> = None;

    for r in ordered {
        let base_for_r = if r.is_compound {
            *comp_running_base.get_or_insert(add_i64(net_minor, non_comp_tax_sum)?)
        } else {
            net_minor
        };
        let eff_ppm = add_i64(r.rate_ppm, r.cess_ppm)?;
        let ad_valorem = mul_ppm_half_up(base_for_r, eff_ppm)?;
        let fixed = r
            .fixed_per_qty_minor
            .checked_mul(qty_nonneg)
            .ok_or(EngineError::MathOverflow)?;
        let tax = add_i64(ad_valorem, fixed)?;
        if r.is_compound {
            comp_running_base = Some(add_i64(base_for_r, tax)?);
        } else {
            non_comp_tax_sum = add_i64(non_comp_tax_sum, tax)?;
        }
        let reason = if tax > 0 || eff_ppm > 0 {
            TaxabilityReason::StandardRated
        } else {
            TaxabilityReason::ZeroRated
        };
        out.push(CalculatedTaxLine {
            target_kind,
            target_id: target_id.to_string(),
            tax_rate_id: Some(r.id.clone()),
            provider_id: "tp_system".to_string(),
            code: r.code.clone(),
            name: r.name.clone(),
            rate_ppm: eff_ppm,
            net_minor,
            tax_minor: tax,
            gross_minor: add_i64(net_minor, tax)?,
            is_inclusive,
            taxability_reason: reason,
        });
    }

    if is_inclusive && !out.is_empty() {
        let target_tax = amount_minor.saturating_sub(net_minor);
        let actual_tax: i64 = out.iter().map(|l| l.tax_minor).try_fold(0_i64, add_i64)?;
        let mut diff = target_tax.checked_sub(actual_tax).ok_or(EngineError::MathOverflow)?;
        for slot in out.iter_mut().rev() {
            if diff == 0 {
                break;
            }
            if diff > 0 {
                slot.tax_minor = add_i64(slot.tax_minor, diff)?;
                slot.gross_minor = add_i64(slot.net_minor, slot.tax_minor)?;
                diff = 0;
            } else {
                let take = (-diff).min(slot.tax_minor);
                slot.tax_minor -= take;
                slot.gross_minor = add_i64(slot.net_minor, slot.tax_minor)?;
                diff += take;
            }
            if slot.tax_minor > 0 {
                slot.taxability_reason = TaxabilityReason::StandardRated;
            }
        }
    }

    Ok(out)
}

pub(crate) fn reason_for_rate(rate_ppm: i64) -> TaxabilityReason {
    if rate_ppm == 0 {
        TaxabilityReason::ZeroRated
    } else {
        TaxabilityReason::StandardRated
    }
}
