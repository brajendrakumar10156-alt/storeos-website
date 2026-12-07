//! Zero-float `rust_decimal` calculation engine and proportional credit/return math (`storeos-order`).

use crate::engine_fsm::{
    compute_refund_headroom, derive_order_fulfillment_status, derive_order_payment_status,
    derive_progress_bps,
};
use crate::engine_totals_credit::accumulate_credit_line_totals;
pub use crate::engine_totals_credit::{compute_mixed_tender_refund_plan, MixedTenderRefundPlan};
use crate::errors::val_err;
use crate::models::{
    HydratedOrderDto, OrderItemTotalsBreakdown, OrderLineItemDto, OrderShippingMethodDto,
    OrderSummaryTotals,
};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use storeos_cart::models::ShippingMethodTotalsBreakdown;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};

fn decimal_from_minor(minor: i64, digits: u8) -> Decimal {
    Decimal::from_i128_with_scale(i128::from(minor), u32::from(digits))
}

fn decimal_to_minor(val: Decimal, digits: u8) -> Result<i64, EngineError> {
    let scaled = val
        .round_dp_with_strategy(u32::from(digits), RoundingStrategy::MidpointAwayFromZero)
        .checked_mul(Decimal::from_i128_with_scale(10_i128.pow(u32::from(digits)), 0))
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
            return Err(val_err("NEGATIVE_TAX_RATE", "Tax rate cannot be negative"));
        }
        sum_ppm = sum_ppm.checked_add(i128::from(r)).ok_or(EngineError::MathOverflow)?;
    }
    Ok(Decimal::from_i128_with_scale(sum_ppm, 6))
}

fn compute_tax_from_rates<'a, I>(
    taxable: Decimal,
    lines: I,
    ratio_if_explicit: Option<Decimal>,
    digits: u8,
) -> Result<Decimal, EngineError>
where
    I: Iterator<Item = (i64, Option<i64>)> + 'a,
{
    let mut total_tax = Decimal::ZERO;
    for (rate_ppm, explicit_minor) in lines {
        let amt = match explicit_minor {
            Some(m) if m >= 0 => {
                let base = decimal_from_minor(m, digits);
                match ratio_if_explicit {
                    Some(ratio) => base.checked_mul(ratio).ok_or(EngineError::MathOverflow)?,
                    None => base,
                }
            }
            _ => {
                let rate = Decimal::from_i128_with_scale(i128::from(rate_ppm), 6);
                taxable.checked_mul(rate).ok_or(EngineError::MathOverflow)?
            }
        };
        total_tax = total_tax.checked_add(amt).ok_or(EngineError::MathOverflow)?;
    }
    Ok(total_tax)
}

fn compute_adj_subtotal<I>(adjs: I, sum_rate: Decimal, digits: u8) -> Result<Decimal, EngineError>
where
    I: Iterator<Item = (i64, bool)>,
{
    let one_plus = Decimal::ONE
        .checked_add(sum_rate)
        .ok_or(EngineError::MathOverflow)?;
    let mut disc = Decimal::ZERO;
    for (amt_minor, is_tax_incl) in adjs {
        if amt_minor <= 0 {
            continue;
        }
        let d = decimal_from_minor(amt_minor, digits);
        let sub = if is_tax_incl && sum_rate > Decimal::ZERO {
            d.checked_div(one_plus).ok_or(EngineError::MathOverflow)?
        } else {
            d
        };
        disc = disc.checked_add(sub).ok_or(EngineError::MathOverflow)?;
    }
    Ok(disc)
}

pub fn calculate_order_item_totals(
    item: &OrderLineItemDto,
    currency: CurrencyCode,
) -> Result<OrderItemTotalsBreakdown, EngineError> {
    let digits = currency.decimal_digits();
    let total_returned = item
        .return_received_quantity
        .checked_add(item.return_dismissed_quantity)
        .ok_or(EngineError::MathOverflow)?;
    let active_qty = item.quantity.saturating_sub(total_returned).max(0);
    let avail_fulfill = active_qty
        .saturating_sub(item.fulfilled_quantity)
        .saturating_sub(item.written_off_quantity)
        .max(0);
    let avail_return = item
        .delivered_quantity
        .saturating_sub(item.return_requested_quantity)
        .saturating_sub(total_returned)
        .saturating_sub(item.written_off_quantity)
        .max(0);

    let sum_rate = sum_rate_decimal(item.tax_lines.iter().map(|t| t.rate_ppm))?;
    let one_plus = Decimal::ONE
        .checked_add(sum_rate)
        .ok_or(EngineError::MathOverflow)?;

    let unit_dec = decimal_from_minor(item.unit_price_minor, digits);
    let orig_qty_dec = Decimal::from_i128_with_scale(i128::from(item.quantity.max(0)), 0);
    let act_qty_dec = Decimal::from_i128_with_scale(i128::from(active_qty), 0);

    let orig_gross_dec = unit_dec.checked_mul(orig_qty_dec).ok_or(EngineError::MathOverflow)?;
    let act_gross_dec = unit_dec.checked_mul(act_qty_dec).ok_or(EngineError::MathOverflow)?;

    let orig_sub_dec = if item.is_tax_inclusive && sum_rate > Decimal::ZERO {
        orig_gross_dec.checked_div(one_plus).ok_or(EngineError::MathOverflow)?
    } else {
        orig_gross_dec
    };
    let act_sub_dec = if item.is_tax_inclusive && sum_rate > Decimal::ZERO {
        act_gross_dec.checked_div(one_plus).ok_or(EngineError::MathOverflow)?
    } else {
        act_gross_dec
    };

    let full_disc_sub = compute_adj_subtotal(
        item.adjustments.iter().map(|a| (a.amount_minor, a.is_tax_inclusive)),
        sum_rate,
        digits,
    )?
    .min(orig_sub_dec);

    let qty_ratio = if item.quantity > 0 {
        act_qty_dec
            .checked_div(orig_qty_dec)
            .ok_or(EngineError::MathOverflow)?
    } else {
        Decimal::ZERO
    };
    let act_disc_sub = full_disc_sub
        .checked_mul(qty_ratio)
        .ok_or(EngineError::MathOverflow)?
        .min(act_sub_dec);

    let act_taxable = (act_sub_dec - act_disc_sub).max(Decimal::ZERO);
    let explicit_ratio = if act_sub_dec > Decimal::ZERO {
        Some(act_taxable.checked_div(orig_sub_dec).unwrap_or(Decimal::ZERO))
    } else {
        Some(Decimal::ZERO)
    };
    let orig_tax_dec = compute_tax_from_rates(
        act_sub_dec,
        item.tax_lines.iter().map(|t| (t.rate_ppm, t.amount_minor)),
        Some(qty_ratio),
        digits,
    )?;
    let tax_dec = compute_tax_from_rates(
        act_taxable,
        item.tax_lines.iter().map(|t| (t.rate_ppm, t.amount_minor)),
        explicit_ratio,
        digits,
    )?;

    let subtotal_minor = decimal_to_minor(act_sub_dec, digits)?;
    let discount_subtotal_minor = decimal_to_minor(act_disc_sub, digits)?;
    let tax_total_minor = decimal_to_minor(tax_dec, digits)?;
    let original_tax_total_minor = decimal_to_minor(orig_tax_dec, digits)?;
    let discount_tax_total_minor = original_tax_total_minor.saturating_sub(tax_total_minor).max(0);
    let discount_total_minor = discount_subtotal_minor
        .checked_add(discount_tax_total_minor)
        .ok_or(EngineError::MathOverflow)?;
    let total_minor = subtotal_minor
        .saturating_sub(discount_subtotal_minor)
        .max(0)
        .checked_add(tax_total_minor)
        .ok_or(EngineError::MathOverflow)?;

    let original_total_minor = if item.is_tax_inclusive {
        decimal_to_minor(act_gross_dec, digits)?
    } else {
        subtotal_minor
            .checked_add(original_tax_total_minor)
            .ok_or(EngineError::MathOverflow)?
    };
    let original_subtotal_minor = if item.is_tax_inclusive {
        original_total_minor.saturating_sub(original_tax_total_minor).max(0)
    } else {
        subtotal_minor
    };

    let full_net_dec = if item.quantity > 0 {
        let full_taxable = (orig_sub_dec - full_disc_sub).max(Decimal::ZERO);
        let full_tax = compute_tax_from_rates(
            full_taxable,
            item.tax_lines.iter().map(|t| (t.rate_ppm, t.amount_minor)),
            None,
            digits,
        )?;
        full_taxable.checked_add(full_tax).ok_or(EngineError::MathOverflow)?
    } else {
        Decimal::ZERO
    };
    let ret_req_total = if item.quantity > 0 && item.return_requested_quantity > 0 {
        let req_dec = Decimal::from_i128_with_scale(i128::from(item.return_requested_quantity), 0);
        let ratio = req_dec.checked_div(orig_qty_dec).ok_or(EngineError::MathOverflow)?;
        let ret_dec = full_net_dec.checked_mul(ratio).ok_or(EngineError::MathOverflow)?;
        decimal_to_minor(ret_dec, digits)?
    } else {
        0
    };

    Ok(OrderItemTotalsBreakdown {
        quantity: item.quantity,
        active_quantity: active_qty,
        available_to_fulfill_qty: avail_fulfill,
        available_to_return_qty: avail_return,
        unit_price_minor: item.unit_price_minor,
        subtotal_minor,
        original_subtotal_minor,
        total_minor,
        original_total_minor,
        discount_total_minor,
        discount_subtotal_minor,
        discount_tax_total_minor,
        tax_total_minor,
        original_tax_total_minor,
        return_requested_total_minor: ret_req_total,
    })
}

pub fn calculate_order_shipping_totals(
    sm: &OrderShippingMethodDto,
    currency: CurrencyCode,
) -> Result<ShippingMethodTotalsBreakdown, EngineError> {
    let digits = currency.decimal_digits();
    let sum_rate = sum_rate_decimal(sm.tax_lines.iter().map(|t| t.rate_ppm))?;
    let one_plus = Decimal::ONE
        .checked_add(sum_rate)
        .ok_or(EngineError::MathOverflow)?;
    let amt_dec = decimal_from_minor(sm.amount_minor, digits);
    let sub_dec = if sm.is_tax_inclusive && sum_rate > Decimal::ZERO {
        amt_dec.checked_div(one_plus).ok_or(EngineError::MathOverflow)?
    } else {
        amt_dec
    };
    let disc_sub = compute_adj_subtotal(
        sm.adjustments.iter().map(|a| (a.amount_minor, a.is_tax_inclusive)),
        sum_rate,
        digits,
    )?
    .min(sub_dec);
    let taxable = (sub_dec - disc_sub).max(Decimal::ZERO);
    let orig_tax_dec = compute_tax_from_rates(
        sub_dec,
        sm.tax_lines.iter().map(|t| (t.rate_ppm, t.amount_minor)),
        None,
        digits,
    )?;
    let ratio = if sub_dec > Decimal::ZERO {
        Some(taxable.checked_div(sub_dec).ok_or(EngineError::MathOverflow)?)
    } else {
        Some(Decimal::ZERO)
    };
    let tax_dec = compute_tax_from_rates(
        taxable,
        sm.tax_lines.iter().map(|t| (t.rate_ppm, t.amount_minor)),
        ratio,
        digits,
    )?;
    let subtotal_minor = decimal_to_minor(sub_dec, digits)?;
    let discount_subtotal_minor = decimal_to_minor(disc_sub, digits)?;
    let tax_total_minor = decimal_to_minor(tax_dec, digits)?;
    let original_tax_total_minor = decimal_to_minor(orig_tax_dec, digits)?;
    let discount_tax_total_minor = original_tax_total_minor.saturating_sub(tax_total_minor).max(0);
    let discount_total_minor = discount_subtotal_minor
        .checked_add(discount_tax_total_minor)
        .ok_or(EngineError::MathOverflow)?;
    let total_minor = subtotal_minor
        .saturating_sub(discount_subtotal_minor)
        .max(0)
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
        original_total_minor.saturating_sub(original_tax_total_minor).max(0)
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

/// Recomputes complete `OrderSummaryTotals` + updates item/shipping breakdowns + derived statuses.
pub fn decorate_order_totals(
    hydrated: &mut HydratedOrderDto,
    restocking_fee_total_minor: i64,
    exchange_bonus_total_minor: i64,
    prior_original_total: Option<i64>,
) -> Result<(), EngineError> {
    let currency = hydrated.order.currency_code;
    let mut s = OrderSummaryTotals {
        restocking_fee_total_minor,
        exchange_bonus_total_minor,
        ..Default::default()
    };

    for item in &mut hydrated.items {
        item.totals = calculate_order_item_totals(item, currency)?;
        s.item_subtotal_minor = s.item_subtotal_minor.checked_add(item.totals.subtotal_minor).ok_or(EngineError::MathOverflow)?;
        s.item_tax_total_minor = s.item_tax_total_minor.checked_add(item.totals.tax_total_minor).ok_or(EngineError::MathOverflow)?;
        s.item_discount_total_minor = s.item_discount_total_minor.checked_add(item.totals.discount_total_minor).ok_or(EngineError::MathOverflow)?;
        s.item_total_minor = s.item_total_minor.checked_add(item.totals.total_minor).ok_or(EngineError::MathOverflow)?;
        s.pending_return_total_minor = s
            .pending_return_total_minor
            .checked_add(item.totals.return_requested_total_minor)
            .ok_or(EngineError::MathOverflow)?;
    }

    for sm in &mut hydrated.shipping_methods {
        sm.totals = calculate_order_shipping_totals(sm, currency)?;
        s.shipping_subtotal_minor = s.shipping_subtotal_minor.checked_add(sm.totals.subtotal_minor).ok_or(EngineError::MathOverflow)?;
        s.shipping_tax_total_minor = s.shipping_tax_total_minor.checked_add(sm.totals.tax_total_minor).ok_or(EngineError::MathOverflow)?;
        s.shipping_discount_total_minor = s.shipping_discount_total_minor.checked_add(sm.totals.discount_total_minor).ok_or(EngineError::MathOverflow)?;
        s.shipping_total_minor = s.shipping_total_minor.checked_add(sm.totals.total_minor).ok_or(EngineError::MathOverflow)?;
    }

    accumulate_credit_line_totals(&hydrated.credit_lines, &mut s)?;

    for tx in &hydrated.transactions {
        if tx.is_dispute_hold {
            s.disputed_total_minor = s
                .disputed_total_minor
                .checked_add(tx.amount_minor)
                .ok_or(EngineError::MathOverflow)?;
            continue;
        }
        s.transaction_total_minor = s
            .transaction_total_minor
            .checked_add(tx.amount_minor)
            .ok_or(EngineError::MathOverflow)?;
        if tx.amount_minor >= 0 {
            s.paid_total_minor = s
                .paid_total_minor
                .checked_add(tx.amount_minor)
                .ok_or(EngineError::MathOverflow)?;
        } else {
            let abs_ref = tx.amount_minor.checked_neg().ok_or(EngineError::MathOverflow)?;
            s.refunded_total_minor = s
                .refunded_total_minor
                .checked_add(abs_ref)
                .ok_or(EngineError::MathOverflow)?;
        }
    }
    s.disputed_total_minor = s.disputed_total_minor.max(0);
    s.refundable_remaining_minor = compute_refund_headroom(
        s.paid_total_minor,
        s.refunded_total_minor,
        s.disputed_total_minor,
    )?;

    s.subtotal_minor = s.item_subtotal_minor.checked_add(s.shipping_subtotal_minor).ok_or(EngineError::MathOverflow)?;
    s.tax_total_minor = s.item_tax_total_minor.checked_add(s.shipping_tax_total_minor).ok_or(EngineError::MathOverflow)?;
    s.discount_total_minor = s.item_discount_total_minor.checked_add(s.shipping_discount_total_minor).ok_or(EngineError::MathOverflow)?;

    let gross_before_credits = s
        .item_total_minor
        .checked_add(s.shipping_total_minor)
        .ok_or(EngineError::MathOverflow)?
        .checked_add(restocking_fee_total_minor.max(0))
        .ok_or(EngineError::MathOverflow)?;
    s.accounting_total_minor = gross_before_credits;
    s.current_order_total_minor = gross_before_credits
        .saturating_sub(s.credit_line_total_minor)
        .max(0);
    s.original_order_total_minor = prior_original_total.unwrap_or(s.current_order_total_minor);
    Paise(s.current_order_total_minor).validate_d1_safe()?;

    s.pending_difference_minor = s
        .current_order_total_minor
        .saturating_sub(s.pending_return_total_minor)
        .saturating_sub(s.transaction_total_minor);

    let (deliv_bps, bill_bps) =
        derive_progress_bps(&hydrated.items, s.current_order_total_minor, s.paid_total_minor);
    s.delivered_pct_bps = deliv_bps;
    s.billed_pct_bps = bill_bps;

    hydrated.order.payment_status = derive_order_payment_status(
        s.current_order_total_minor,
        s.paid_total_minor,
        s.refunded_total_minor,
        s.disputed_total_minor,
        hydrated.order.status,
    );
    hydrated.order.fulfillment_status =
        derive_order_fulfillment_status(&hydrated.items, hydrated.order.status);
    hydrated.summary = s;
    Ok(())
}

/// Re-computes order totals preserving existing restocking fees, exchange bonuses, and original total.
pub fn redecorate_order_totals(hydrated: &mut HydratedOrderDto) -> Result<(), EngineError> {
    let restock = hydrated.summary.restocking_fee_total_minor;
    let bonus = hydrated.summary.exchange_bonus_total_minor;
    let orig = Some(hydrated.summary.original_order_total_minor);
    decorate_order_totals(hydrated, restock, bonus, orig)
}
