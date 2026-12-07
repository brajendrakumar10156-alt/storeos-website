//! Zero-float `rust_decimal` per-line and per-shipping calculation helpers (`storeos-cart`).

use crate::models::{LineItemTotalsBreakdown, ShippingMethodTotalsBreakdown};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};

fn decimal_from_minor(minor: i64, digits: u8) -> Decimal {
    Decimal::from_i128_with_scale(i128::from(minor), u32::from(digits))
}

fn decimal_to_minor(val: Decimal, digits: u8) -> Result<i64, EngineError> {
    let scaled = val
        .round_dp_with_strategy(u32::from(digits), RoundingStrategy::MidpointAwayFromZero)
        .checked_mul(Decimal::from_i128_with_scale(
            10_i128.pow(u32::from(digits)),
            0,
        ))
        .ok_or(EngineError::MathOverflow)?;
    let out = scaled
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
        .to_i64()
        .ok_or(EngineError::MathOverflow)?;
    Paise(out).validate_d1_safe()?;
    Ok(out)
}

fn sum_rate_decimal(rate_ppms: impl Iterator<Item = i64>) -> Result<Decimal, EngineError> {
    let mut sum_ppm: i128 = 0;
    for r in rate_ppms {
        if r < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_TAX_RATE",
                message: "Tax rate cannot be negative".to_string(),
            });
        }
        sum_ppm = sum_ppm.checked_add(i128::from(r)).ok_or(EngineError::MathOverflow)?;
    }
    Ok(Decimal::from_i128_with_scale(sum_ppm, 6))
}

fn compute_tax_from_rates<'a, I>(
    taxable: Decimal,
    lines: I,
    digits: u8,
) -> Result<Decimal, EngineError>
where
    I: Iterator<Item = (i64, Option<i64>)> + 'a,
{
    let mut total_tax = Decimal::ZERO;
    for (rate_ppm, explicit_minor) in lines {
        let amt = match explicit_minor {
            Some(m) if m >= 0 => decimal_from_minor(m, digits),
            _ => {
                let rate = Decimal::from_i128_with_scale(i128::from(rate_ppm), 6);
                taxable.checked_mul(rate).ok_or(EngineError::MathOverflow)?
            }
        };
        total_tax = total_tax.checked_add(amt).ok_or(EngineError::MathOverflow)?;
    }
    Ok(total_tax)
}

fn compute_adjustments_subtotal<I>(
    adjustments: I,
    sum_tax_rate: Decimal,
    digits: u8,
) -> Result<Decimal, EngineError>
where
    I: Iterator<Item = (i64, bool)>,
{
    let one_plus_rate = Decimal::ONE
        .checked_add(sum_tax_rate)
        .ok_or(EngineError::MathOverflow)?;
    let mut disc_sub = Decimal::ZERO;
    for (amount_minor, is_tax_incl) in adjustments {
        if amount_minor <= 0 {
            continue;
        }
        let amt_dec = decimal_from_minor(amount_minor, digits);
        let sub = if is_tax_incl && sum_tax_rate > Decimal::ZERO {
            amt_dec
                .checked_div(one_plus_rate)
                .ok_or(EngineError::MathOverflow)?
        } else {
            amt_dec
        };
        disc_sub = disc_sub.checked_add(sub).ok_or(EngineError::MathOverflow)?;
    }
    Ok(disc_sub)
}

/// Computes exact decimal breakdown for a single cart line item (zero persistent side effects).
pub fn calculate_line_item_totals(
    item: &crate::models::CartLineItemDto,
    currency: CurrencyCode,
) -> Result<LineItemTotalsBreakdown, EngineError> {
    let digits = currency.decimal_digits();
    let sum_rate = sum_rate_decimal(item.tax_lines.iter().map(|t| t.rate_ppm))?;
    let one_plus_rate = Decimal::ONE
        .checked_add(sum_rate)
        .ok_or(EngineError::MathOverflow)?;

    let gross_unit = decimal_from_minor(item.unit_price_minor, digits);
    let qty_dec = Decimal::from_i128_with_scale(i128::from(item.quantity), 0);
    let full_price_dec = gross_unit.checked_mul(qty_dec).ok_or(EngineError::MathOverflow)?;

    let subtotal_dec = if item.is_tax_inclusive && sum_rate > Decimal::ZERO {
        full_price_dec
            .checked_div(one_plus_rate)
            .ok_or(EngineError::MathOverflow)?
    } else {
        full_price_dec
    };

    let raw_disc_sub = compute_adjustments_subtotal(
        item.adjustments
            .iter()
            .map(|a| (a.amount_minor, a.is_tax_inclusive)),
        sum_rate,
        digits,
    )?;
    let disc_sub = raw_disc_sub.min(subtotal_dec);
    let taxable_after_disc = (subtotal_dec - disc_sub).max(Decimal::ZERO);

    let has_explicit_tax = item.tax_lines.iter().any(|t| t.amount_minor.is_some());
    let orig_tax_dec = compute_tax_from_rates(
        subtotal_dec,
        item.tax_lines
            .iter()
            .map(|t| (t.rate_ppm, t.amount_minor)),
        digits,
    )?;
    let tax_dec = if has_explicit_tax && disc_sub > Decimal::ZERO && subtotal_dec > Decimal::ZERO {
        let ratio = taxable_after_disc
            .checked_div(subtotal_dec)
            .ok_or(EngineError::MathOverflow)?;
        orig_tax_dec.checked_mul(ratio).ok_or(EngineError::MathOverflow)?
    } else {
        compute_tax_from_rates(
            taxable_after_disc,
            item.tax_lines
                .iter()
                .map(|t| (t.rate_ppm, t.amount_minor)),
            digits,
        )?
    };

    let subtotal_minor = decimal_to_minor(subtotal_dec, digits)?;
    let discount_subtotal_minor = decimal_to_minor(disc_sub, digits)?;
    let tax_total_minor = decimal_to_minor(tax_dec, digits)?;
    let original_tax_total_minor = decimal_to_minor(orig_tax_dec, digits)?;
    let discount_tax_total_minor = original_tax_total_minor.saturating_sub(tax_total_minor);
    let discount_total_minor = discount_subtotal_minor
        .checked_add(discount_tax_total_minor)
        .ok_or(EngineError::MathOverflow)?;

    let total_minor = subtotal_minor
        .saturating_sub(discount_subtotal_minor)
        .checked_add(tax_total_minor)
        .ok_or(EngineError::MathOverflow)?;

    let original_total_minor = if item.is_tax_inclusive {
        decimal_to_minor(full_price_dec, digits)?
    } else {
        subtotal_minor
            .checked_add(original_tax_total_minor)
            .ok_or(EngineError::MathOverflow)?
    };
    let original_subtotal_minor = if item.is_tax_inclusive {
        original_total_minor.saturating_sub(original_tax_total_minor)
    } else {
        subtotal_minor
    };
    let compare_at_subtotal_minor = item
        .compare_at_unit_price_minor
        .map(|cmp| cmp.checked_mul(item.quantity).ok_or(EngineError::MathOverflow))
        .transpose()?
        .unwrap_or(original_total_minor);

    Ok(LineItemTotalsBreakdown {
        quantity: item.quantity,
        unit_price_minor: item.unit_price_minor,
        compare_at_subtotal_minor,
        subtotal_minor,
        original_subtotal_minor,
        total_minor,
        original_total_minor,
        discount_total_minor,
        discount_subtotal_minor,
        discount_tax_total_minor,
        tax_total_minor,
        original_tax_total_minor,
    })
}

/// Computes exact decimal breakdown for a single shipping method.
pub fn calculate_shipping_method_totals(
    sm: &crate::models::CartShippingMethodDto,
    currency: CurrencyCode,
) -> Result<ShippingMethodTotalsBreakdown, EngineError> {
    let digits = currency.decimal_digits();
    let sum_rate = sum_rate_decimal(sm.tax_lines.iter().map(|t| t.rate_ppm))?;
    let one_plus_rate = Decimal::ONE
        .checked_add(sum_rate)
        .ok_or(EngineError::MathOverflow)?;

    let amount_dec = decimal_from_minor(sm.amount_minor, digits);
    let subtotal_dec = if sm.is_tax_inclusive && sum_rate > Decimal::ZERO {
        amount_dec
            .checked_div(one_plus_rate)
            .ok_or(EngineError::MathOverflow)?
    } else {
        amount_dec
    };
    let disc_sub = compute_adjustments_subtotal(
        sm.adjustments
            .iter()
            .map(|a| (a.amount_minor, a.is_tax_inclusive)),
        sum_rate,
        digits,
    )?
    .min(subtotal_dec);
    let taxable = (subtotal_dec - disc_sub).max(Decimal::ZERO);

    let orig_tax_dec = compute_tax_from_rates(
        subtotal_dec,
        sm.tax_lines.iter().map(|t| (t.rate_ppm, t.amount_minor)),
        digits,
    )?;
    let tax_dec = compute_tax_from_rates(
        taxable,
        sm.tax_lines.iter().map(|t| (t.rate_ppm, t.amount_minor)),
        digits,
    )?;

    let subtotal_minor = decimal_to_minor(subtotal_dec, digits)?;
    let discount_subtotal_minor = decimal_to_minor(disc_sub, digits)?;
    let tax_total_minor = decimal_to_minor(tax_dec, digits)?;
    let original_tax_total_minor = decimal_to_minor(orig_tax_dec, digits)?;
    let discount_tax_total_minor = original_tax_total_minor.saturating_sub(tax_total_minor);
    let discount_total_minor = discount_subtotal_minor
        .checked_add(discount_tax_total_minor)
        .ok_or(EngineError::MathOverflow)?;
    let total_minor = subtotal_minor
        .saturating_sub(discount_subtotal_minor)
        .checked_add(tax_total_minor)
        .ok_or(EngineError::MathOverflow)?;
    let original_total_minor = if sm.is_tax_inclusive {
        sm.amount_minor
    } else {
        subtotal_minor
            .checked_add(original_tax_total_minor)
            .ok_or(EngineError::MathOverflow)?
    };
    let original_subtotal_minor = if sm.is_tax_inclusive {
        original_total_minor.saturating_sub(original_tax_total_minor)
    } else {
        subtotal_minor
    };

    Ok(ShippingMethodTotalsBreakdown {
        subtotal_minor,
        original_subtotal_minor,
        total_minor,
        original_total_minor,
        discount_total_minor,
        discount_subtotal_minor,
        discount_tax_total_minor,
        tax_total_minor,
        original_tax_total_minor,
    })
}
