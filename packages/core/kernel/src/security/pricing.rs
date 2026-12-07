//! Server-authoritative cart pricing returning `VerifiedServerAmount` typestate.
//!
//! Blocks client price/total tampering at the kernel boundary so BYO payment gateways
//! never receive an unverified client-supplied amount.

use crate::types::{CurrencyCode, EngineError, Money, Paise, VariantId, VerifiedServerAmount};

/// Line item comparing authoritative DB unit price against optional client claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoritativeLineCheck {
    pub variant_id: VariantId,
    pub qty: u32,
    pub unit_price: Paise,
    pub client_submitted_unit_price: Option<Paise>,
}

/// Computes authoritative checkout total in `Money` and promotes it into `VerifiedServerAmount`.
pub fn assert_authoritative_cart_totals(
    currency: CurrencyCode,
    items: &[AuthoritativeLineCheck],
    shipping: Paise,
    discount: Paise,
    tax: Paise,
    client_submitted_total: Option<Paise>,
) -> Result<VerifiedServerAmount, EngineError> {
    if items.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_CART",
            message: "Cannot calculate totals for an empty cart".to_string(),
        });
    }
    if shipping.0 < 0 || discount.0 < 0 || tax.0 < 0 {
        return Err(EngineError::Validation {
            code: "NEGATIVE_FEE",
            message: "Shipping, discount, and tax must be non-negative".to_string(),
        });
    }

    let mut subtotal = Paise::ZERO;
    for line in items {
        if line.unit_price.0 < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_UNIT_PRICE",
                message: format!("Negative DB price on variant {}", line.variant_id),
            });
        }
        if let Some(claimed) = line.client_submitted_unit_price
            && claimed != line.unit_price
        {
            return Err(EngineError::PriceTampered {
                expected_minor: line.unit_price.0,
                got_minor: claimed.0,
            });
        }
        let line_sum = line.unit_price.checked_mul_qty(line.qty)?;
        subtotal = subtotal.checked_add(line_sum)?;
    }

    let capped_discount = if discount > subtotal { subtotal } else { discount };
    let grand_total = subtotal
        .checked_sub(capped_discount)?
        .checked_add(shipping)?
        .checked_add(tax)?;
    grand_total.as_d1_safe_i64()?;

    if let Some(claimed_total) = client_submitted_total
        && claimed_total != grand_total
    {
        return Err(EngineError::PriceTampered {
            expected_minor: grand_total.0,
            got_minor: claimed_total.0,
        });
    }

    let money = Money::new(grand_total, currency)?;
    VerifiedServerAmount::seal(money)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn blocks_tampered_line_or_grand_total_and_mints_verified_amount() {
        let v = VariantId::new();
        let line = AuthoritativeLineCheck {
            variant_id: v.clone(),
            qty: 2,
            unit_price: Paise(50_000),
            client_submitted_unit_price: Some(Paise(100)),
        };
        assert!(matches!(
            assert_authoritative_cart_totals(
                CurrencyCode::INR,
                &[line],
                Paise::ZERO,
                Paise::ZERO,
                Paise::ZERO,
                None,
            ),
            Err(EngineError::PriceTampered {
                expected_minor: 50_000,
                got_minor: 100
            })
        ));

        let ok_line = AuthoritativeLineCheck {
            variant_id: v,
            qty: 2,
            unit_price: Paise(50_000),
            client_submitted_unit_price: Some(Paise(50_000)),
        };
        let verified = assert_authoritative_cart_totals(
            CurrencyCode::INR,
            &[ok_line],
            Paise(5_000),
            Paise(10_000),
            Paise(17_100),
            Some(Paise(112_100)),
        )
        .expect("authoritative calculation");
        assert_eq!(verified.as_money().amount, Paise(112_100));
    }
}
