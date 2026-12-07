//! Aggregate cart totals decoration, free-shipping threshold meter, Advance-COD split,
//! and kernel `VerifiedServerAmount` typestate sealing (`storeos-cart`).

use crate::engine_totals::{calculate_line_item_totals, calculate_shipping_method_totals};
use crate::models::{CartTotalsBreakdown, CreditLineKind, HydratedCartDto};
use std::collections::HashMap;
use storeos_kernel::security::pricing::{assert_authoritative_cart_totals, AuthoritativeLineCheck};
use storeos_kernel::types::{CartLineItemId, EngineError, Paise, VariantId, VerifiedServerAmount};

/// Decorates all line items, shipping methods, and aggregate cart totals deterministically.
pub fn decorate_cart_totals(hydrated: &mut HydratedCartDto) -> Result<(), EngineError> {
    let currency = hydrated.cart.currency_code;
    let mut b = CartTotalsBreakdown::default();

    for item in &mut hydrated.items {
        item.totals = calculate_line_item_totals(item, currency)?;
        b.item_count = b.item_count.checked_add(item.quantity).ok_or(EngineError::MathOverflow)?;
        b.item_subtotal_minor = b.item_subtotal_minor.checked_add(item.totals.subtotal_minor).ok_or(EngineError::MathOverflow)?;
        b.original_item_subtotal_minor = b.original_item_subtotal_minor.checked_add(item.totals.original_subtotal_minor).ok_or(EngineError::MathOverflow)?;
        b.item_tax_total_minor = b.item_tax_total_minor.checked_add(item.totals.tax_total_minor).ok_or(EngineError::MathOverflow)?;
        b.original_item_tax_total_minor = b.original_item_tax_total_minor.checked_add(item.totals.original_tax_total_minor).ok_or(EngineError::MathOverflow)?;
        b.item_discount_total_minor = b.item_discount_total_minor.checked_add(item.totals.discount_total_minor).ok_or(EngineError::MathOverflow)?;
        b.item_total_minor = b.item_total_minor.checked_add(item.totals.total_minor).ok_or(EngineError::MathOverflow)?;
        b.original_item_total_minor = b.original_item_total_minor.checked_add(item.totals.original_total_minor).ok_or(EngineError::MathOverflow)?;
        b.discount_subtotal_minor = b.discount_subtotal_minor.checked_add(item.totals.discount_subtotal_minor).ok_or(EngineError::MathOverflow)?;
        b.discount_tax_total_minor = b.discount_tax_total_minor.checked_add(item.totals.discount_tax_total_minor).ok_or(EngineError::MathOverflow)?;
    }

    for sm in &mut hydrated.shipping_methods {
        sm.totals = calculate_shipping_method_totals(sm, currency)?;
        b.shipping_subtotal_minor = b.shipping_subtotal_minor.checked_add(sm.totals.subtotal_minor).ok_or(EngineError::MathOverflow)?;
        b.original_shipping_subtotal_minor = b.original_shipping_subtotal_minor.checked_add(sm.totals.original_subtotal_minor).ok_or(EngineError::MathOverflow)?;
        b.shipping_tax_total_minor = b.shipping_tax_total_minor.checked_add(sm.totals.tax_total_minor).ok_or(EngineError::MathOverflow)?;
        b.original_shipping_tax_total_minor = b.original_shipping_tax_total_minor.checked_add(sm.totals.original_tax_total_minor).ok_or(EngineError::MathOverflow)?;
        b.shipping_discount_total_minor = b.shipping_discount_total_minor.checked_add(sm.totals.discount_total_minor).ok_or(EngineError::MathOverflow)?;
        b.shipping_total_minor = b.shipping_total_minor.checked_add(sm.totals.total_minor).ok_or(EngineError::MathOverflow)?;
        b.original_shipping_total_minor = b.original_shipping_total_minor.checked_add(sm.totals.original_total_minor).ok_or(EngineError::MathOverflow)?;
        b.discount_subtotal_minor = b.discount_subtotal_minor.checked_add(sm.totals.discount_subtotal_minor).ok_or(EngineError::MathOverflow)?;
        b.discount_tax_total_minor = b.discount_tax_total_minor.checked_add(sm.totals.discount_tax_total_minor).ok_or(EngineError::MathOverflow)?;
    }

    for credit in &hydrated.credit_lines {
        b.credit_line_total_minor = b
            .credit_line_total_minor
            .checked_add(credit.amount_minor)
            .ok_or(EngineError::MathOverflow)?;
        match credit.kind {
            CreditLineKind::GiftCard => {
                b.gift_card_total_minor = b.gift_card_total_minor.checked_add(credit.amount_minor).ok_or(EngineError::MathOverflow)?;
            }
            CreditLineKind::StoreCredit => {
                b.store_credit_total_minor = b.store_credit_total_minor.checked_add(credit.amount_minor).ok_or(EngineError::MathOverflow)?;
            }
            CreditLineKind::LoyaltyPoints => {
                b.loyalty_points_total_minor = b.loyalty_points_total_minor.checked_add(credit.amount_minor).ok_or(EngineError::MathOverflow)?;
            }
            CreditLineKind::CompanyCredit => {
                b.company_credit_total_minor = b.company_credit_total_minor.checked_add(credit.amount_minor).ok_or(EngineError::MathOverflow)?;
            }
        }
    }

    b.subtotal_minor = b.item_subtotal_minor.checked_add(b.shipping_subtotal_minor).ok_or(EngineError::MathOverflow)?;
    b.original_subtotal_minor = b.original_item_subtotal_minor.checked_add(b.original_shipping_subtotal_minor).ok_or(EngineError::MathOverflow)?;
    b.tax_total_minor = b.item_tax_total_minor.checked_add(b.shipping_tax_total_minor).ok_or(EngineError::MathOverflow)?;
    b.original_tax_total_minor = b.original_item_tax_total_minor.checked_add(b.original_shipping_tax_total_minor).ok_or(EngineError::MathOverflow)?;
    b.discount_total_minor = b.item_discount_total_minor.checked_add(b.shipping_discount_total_minor).ok_or(EngineError::MathOverflow)?;
    b.original_total_minor = b.original_item_total_minor.checked_add(b.original_shipping_total_minor).ok_or(EngineError::MathOverflow)?;

    let before_credits = b.item_total_minor.checked_add(b.shipping_total_minor).ok_or(EngineError::MathOverflow)?;
    b.total_minor = before_credits.saturating_sub(b.credit_line_total_minor).max(0);
    Paise(b.total_minor).validate_d1_safe()?;

    if let Some(thresh) = hydrated.cart.free_shipping_threshold_minor {
        b.remaining_for_free_shipping_minor = thresh.saturating_sub(b.item_total_minor).max(0);
    }

    hydrated.totals = b;
    Ok(())
}

/// Computes Advance-COD split using integer basis points (`0..=10_000`) with exact ceiling rounding.
pub fn compute_cod_advance_split(
    total_minor: i64,
    is_cod_payment: bool,
    advance_prepaid_bps: Option<i64>,
) -> Result<(i64, i64), EngineError> {
    if !is_cod_payment {
        return Ok((total_minor, 0));
    }
    let bps = advance_prepaid_bps.unwrap_or(0);
    if !(0..=10_000).contains(&bps) {
        return Err(EngineError::Validation {
            code: "INVALID_ADVANCE_BPS",
            message: "advance_prepaid_bps must be within 0..=10000".to_string(),
        });
    }
    if bps == 0 || total_minor <= 0 {
        return Ok((0, total_minor.max(0)));
    }
    let num = i128::from(total_minor) * i128::from(bps);
    let adv = i64::try_from((num + 9_999) / 10_000).map_err(|_| EngineError::MathOverflow)?;
    let clamped_adv = adv.min(total_minor);
    Ok((clamped_adv, total_minor - clamped_adv))
}

/// Seals server-verified cart payable total using `storeos-kernel` typestate proof.
pub fn seal_authoritative_cart_amount(
    cart: &HydratedCartDto,
    client_submitted_line_prices: &HashMap<CartLineItemId, i64>,
    client_submitted_total_minor: Option<i64>,
) -> Result<VerifiedServerAmount, EngineError> {
    if cart.items.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_CART",
            message: "Cannot seal payment amount for an empty cart".to_string(),
        });
    }
    for item in &cart.items {
        if let Some(&claimed) = client_submitted_line_prices.get(&item.id)
            && claimed != item.unit_price_minor
        {
            return Err(EngineError::PriceTampered {
                expected_minor: item.unit_price_minor,
                got_minor: claimed,
            });
        }
    }
    if let Some(claimed_total) = client_submitted_total_minor
        && claimed_total != cart.totals.total_minor
    {
        return Err(EngineError::PriceTampered {
            expected_minor: cart.totals.total_minor,
            got_minor: claimed_total,
        });
    }
    let check_line = vec![AuthoritativeLineCheck {
        variant_id: VariantId::new(),
        qty: 1,
        unit_price: Paise(cart.totals.total_minor),
        client_submitted_unit_price: None,
    }];
    assert_authoritative_cart_totals(
        cart.cart.currency_code,
        &check_line,
        Paise::ZERO,
        Paise::ZERO,
        Paise::ZERO,
        client_submitted_total_minor.map(Paise),
    )
}
