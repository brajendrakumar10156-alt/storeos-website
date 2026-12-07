//! Mixed-tender credit accumulation & deterministic Reverse-Priority vs Proportional refund splitting
//! (`storeos-order`). Pure integer & `rust_decimal` math (zero floats).

use crate::engine_fsm::validate_refund_within_headroom;
use crate::errors::val_err;
use crate::models::{HydratedOrderDto, OrderCreditLineDto, OrderCreditLineKind, OrderSummaryTotals};
use crate::models_ops::{CodRefundMode, ReturnRefundMethod, StoreOrderPolicyDto};
use crate::models::OrderPaymentMode;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{EngineError, Paise};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixedTenderRefundPlan {
    pub cash_refund_minor: i64,
    pub store_credit_refund_minor: i64,
    pub gift_card_refund_minor: i64,
    pub loyalty_points_refund_minor: i64,
}

pub(crate) fn is_return_or_claim_refund_line(cl: &OrderCreditLineDto) -> bool {
    cl.kind == OrderCreditLineKind::RefundCredit
        || cl.kind == OrderCreditLineKind::ExchangeBonus
        || cl
            .metadata
            .get("is_return_refund")
            .and_then(|v| v.as_bool())
            == Some(true)
}

pub(crate) fn accumulate_credit_line_totals(
    credit_lines: &[OrderCreditLineDto],
    s: &mut OrderSummaryTotals,
) -> Result<(), EngineError> {
    let mut refunded_credits_minor: i64 = 0;
    for cl in credit_lines {
        s.credit_line_total_minor = s
            .credit_line_total_minor
            .checked_add(cl.amount_minor)
            .ok_or(EngineError::MathOverflow)?;
        if is_return_or_claim_refund_line(cl) {
            let method_str = cl.metadata.get("refund_method").and_then(|v| v.as_str());
            if cl.kind != OrderCreditLineKind::ExchangeBonus
                && method_str != Some("ORIGINAL_PAYMENT")
            {
                refunded_credits_minor = refunded_credits_minor
                    .checked_add(cl.amount_minor)
                    .ok_or(EngineError::MathOverflow)?;
            }
            continue;
        }
        match cl.kind {
            OrderCreditLineKind::GiftCard => {
                s.gift_card_paid_minor = s
                    .gift_card_paid_minor
                    .checked_add(cl.amount_minor)
                    .ok_or(EngineError::MathOverflow)?;
            }
            OrderCreditLineKind::StoreCredit => {
                s.store_credit_paid_minor = s
                    .store_credit_paid_minor
                    .checked_add(cl.amount_minor)
                    .ok_or(EngineError::MathOverflow)?;
            }
            OrderCreditLineKind::LoyaltyPoints => {
                s.loyalty_points_paid_minor = s
                    .loyalty_points_paid_minor
                    .checked_add(cl.amount_minor)
                    .ok_or(EngineError::MathOverflow)?;
            }
            OrderCreditLineKind::CompanyCredit
            | OrderCreditLineKind::RefundCredit
            | OrderCreditLineKind::ExchangeBonus => {}
        }
    }
    let tender_credits = s
        .gift_card_paid_minor
        .checked_add(s.store_credit_paid_minor)
        .and_then(|v| v.checked_add(s.loyalty_points_paid_minor))
        .ok_or(EngineError::MathOverflow)?;
    s.refundable_credit_remaining_minor = tender_credits.saturating_sub(refunded_credits_minor).max(0);
    Ok(())
}

/// Remaining refundable capacity specifically attributable to original GiftCard tender lines.
pub fn remaining_gift_card_refund_headroom(credit_lines: &[OrderCreditLineDto]) -> Result<i64, EngineError> {
    let mut paid: i64 = 0;
    let mut refunded_to_gc: i64 = 0;
    for cl in credit_lines {
        if is_return_or_claim_refund_line(cl) {
            if cl.metadata.get("refund_method").and_then(|v| v.as_str()) == Some("GIFT_CARD") {
                refunded_to_gc = refunded_to_gc
                    .checked_add(cl.amount_minor)
                    .ok_or(EngineError::MathOverflow)?;
            }
            continue;
        }
        if cl.kind == OrderCreditLineKind::GiftCard {
            paid = paid
                .checked_add(cl.amount_minor)
                .ok_or(EngineError::MathOverflow)?;
        }
    }
    Ok(paid.saturating_sub(refunded_to_gc).max(0))
}

/// Overall remaining refundable capacity across all settlement methods (Cash/UPI, GiftCard, StoreCredit).
pub fn remaining_order_refund_headroom(hydrated: &HydratedOrderDto) -> Result<i64, EngineError> {
    let mut non_op_refunded: i64 = 0;
    let mut op_refunded_lines: i64 = 0;
    for cl in &hydrated.credit_lines {
        if !is_return_or_claim_refund_line(cl) || cl.kind == OrderCreditLineKind::ExchangeBonus {
            continue;
        }
        if cl.metadata.get("refund_method").and_then(|v| v.as_str()) == Some("ORIGINAL_PAYMENT") {
            op_refunded_lines = op_refunded_lines
                .checked_add(cl.amount_minor)
                .ok_or(EngineError::MathOverflow)?;
        } else {
            non_op_refunded = non_op_refunded
                .checked_add(cl.amount_minor)
                .ok_or(EngineError::MathOverflow)?;
        }
    }
    let cash_refunded = hydrated.summary.refunded_total_minor.max(op_refunded_lines);
    let total_refunded = cash_refunded
        .checked_add(non_op_refunded)
        .and_then(|v| v.checked_add(hydrated.summary.disputed_total_minor))
        .ok_or(EngineError::MathOverflow)?;
    let orig_tenders = hydrated
        .summary
        .gift_card_paid_minor
        .checked_add(hydrated.summary.store_credit_paid_minor)
        .and_then(|v| v.checked_add(hydrated.summary.loyalty_points_paid_minor))
        .ok_or(EngineError::MathOverflow)?;
    let order_ceiling = hydrated
        .summary
        .original_order_total_minor
        .checked_add(orig_tenders)
        .ok_or(EngineError::MathOverflow)?
        .max(hydrated.summary.accounting_total_minor);
    Ok(order_ceiling.saturating_sub(total_refunded).max(0))
}

/// Enforces GiftCard tender presence and `CodRefundMode::StoreWalletOnly` policy on returns & claims.
pub fn validate_refund_method_policy(
    hydrated: &HydratedOrderDto,
    policy: &StoreOrderPolicyDto,
    method: ReturnRefundMethod,
) -> Result<(), EngineError> {
    if method == ReturnRefundMethod::GiftCard && hydrated.summary.gift_card_paid_minor <= 0 {
        return Err(val_err(
            "NO_GIFT_CARD_TENDER",
            "Order has no GiftCard tender eligible for gift card refund",
        ));
    }
    let allowed_cod_wallet_method = method == ReturnRefundMethod::StoreCredit
        || (method == ReturnRefundMethod::GiftCard && hydrated.summary.gift_card_paid_minor > 0);
    if matches!(hydrated.order.payment_mode, OrderPaymentMode::Cod | OrderPaymentMode::AdvanceCod)
        && policy.cod_refund_mode == CodRefundMode::StoreWalletOnly
        && !allowed_cod_wallet_method
    {
        return Err(val_err(
            "COD_STORE_WALLET_ONLY",
            "COD returns and claims must be credited to StoreCredit wallet per policy",
        ));
    }
    Ok(())
}

/// Enforces COD StoreWalletOnly policy, GiftCard tender headroom, OriginalPayment headroom, and total ceiling.
pub fn validate_return_or_claim_refund_settlement(
    hydrated: &HydratedOrderDto,
    policy: &StoreOrderPolicyDto,
    method: ReturnRefundMethod,
    amount_minor: i64,
) -> Result<(), EngineError> {
    validate_refund_method_policy(hydrated, policy, method)?;
    if method == ReturnRefundMethod::GiftCard {
        let gc_headroom = remaining_gift_card_refund_headroom(&hydrated.credit_lines)?;
        if amount_minor > gc_headroom {
            return Err(val_err(
                "REFUND_EXCEEDS_GIFT_CARD_TENDER",
                format!("Refund amount {amount_minor} exceeds remaining GiftCard tender {gc_headroom}"),
            ));
        }
    }
    if method == ReturnRefundMethod::OriginalPayment {
        validate_refund_within_headroom(
            hydrated.summary.paid_total_minor,
            hydrated.summary.refunded_total_minor,
            hydrated.summary.disputed_total_minor,
            amount_minor,
        )?;
    }
    let order_headroom = remaining_order_refund_headroom(hydrated)?;
    if amount_minor > order_headroom {
        return Err(val_err(
            "REFUND_EXCEEDS_ORDER_HEADROOM",
            format!("Refund amount {amount_minor} exceeds remaining order refund headroom {order_headroom}"),
        ));
    }
    Ok(())
}

/// Computes exact minor refund split across Cash/UPI (or COD->StoreCredit), GiftCard, and LoyaltyPoints.
/// - `reverse_priority = true` (default): Cash/UPI -> Original GiftCard -> LoyaltyPoints.
/// - `reverse_priority = false`: Proportional largest-remainder split across remaining capacities.
/// - `cod_cash_to_store_wallet = true`: Routes the Cash/COD portion into `store_credit_refund_minor`
///   while preserving `gift_card_refund_minor` on the original GiftCard.
pub fn compute_mixed_tender_refund_plan(
    cash_remaining_minor: i64,
    gift_card_remaining_minor: i64,
    loyalty_remaining_minor: i64,
    requested_refund_minor: i64,
    reverse_priority: bool,
    cod_cash_to_store_wallet: bool,
) -> Result<MixedTenderRefundPlan, EngineError> {
    if cash_remaining_minor < 0
        || gift_card_remaining_minor < 0
        || loyalty_remaining_minor < 0
        || requested_refund_minor < 0
    {
        return Err(val_err(
            "NEGATIVE_REFUND_INPUT",
            "Mixed tender refund inputs cannot be negative",
        ));
    }
    Paise(requested_refund_minor).validate_d1_safe()?;
    let total_avail = cash_remaining_minor
        .checked_add(gift_card_remaining_minor)
        .and_then(|v| v.checked_add(loyalty_remaining_minor))
        .ok_or(EngineError::MathOverflow)?;
    if requested_refund_minor > total_avail {
        return Err(val_err(
            "REFUND_EXCEEDS_TENDER_CAPACITY",
            format!(
                "Requested refund {requested_refund_minor} exceeds available tender headroom {total_avail}"
            ),
        ));
    }
    if requested_refund_minor == 0 {
        return Ok(MixedTenderRefundPlan::default());
    }

    let (raw_cash, gc, lp) = if reverse_priority {
        let c = requested_refund_minor.min(cash_remaining_minor);
        let after_c = requested_refund_minor - c;
        let g = after_c.min(gift_card_remaining_minor);
        let l = (after_c - g).min(loyalty_remaining_minor);
        (c, g, l)
    } else {
        let caps = [cash_remaining_minor, gift_card_remaining_minor, loyalty_remaining_minor];
        let mut alloc = [0_i64; 3];
        let mut remainders: Vec<(usize, i128)> = Vec::with_capacity(3);
        let mut allocated: i64 = 0;
        let den = Decimal::from(total_avail);
        let req_dec = Decimal::from(requested_refund_minor);
        for idx in 0..3 {
            let cap = caps.get(idx).copied().unwrap_or(0);
            if cap <= 0 {
                continue;
            }
            let exact = Decimal::from(cap)
                .checked_mul(req_dec)
                .and_then(|v| v.checked_div(den))
                .ok_or(EngineError::MathOverflow)?;
            let floored = exact
                .round_dp_with_strategy(0, RoundingStrategy::ToZero)
                .to_i64()
                .ok_or(EngineError::MathOverflow)?
                .min(cap);
            if let Some(slot) = alloc.get_mut(idx) {
                *slot = floored;
            }
            allocated = allocated.checked_add(floored).ok_or(EngineError::MathOverflow)?;
            let frac = exact - Decimal::from(floored);
            let scaled = frac
                .checked_mul(Decimal::from(1_000_000_i64))
                .ok_or(EngineError::MathOverflow)?
                .round_dp_with_strategy(0, RoundingStrategy::ToZero)
                .to_i128()
                .unwrap_or(0);
            remainders.push((idx, scaled));
        }
        remainders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut rem = requested_refund_minor - allocated;
        for (idx, _) in remainders {
            if rem <= 0 {
                break;
            }
            let cap = caps.get(idx).copied().unwrap_or(0);
            let cur = alloc.get(idx).copied().unwrap_or(0);
            let room = cap.saturating_sub(cur);
            if room > 0 {
                let add = rem.min(room);
                if let Some(slot) = alloc.get_mut(idx) {
                    *slot += add;
                }
                rem -= add;
            }
        }
        (
            alloc.first().copied().unwrap_or(0),
            alloc.get(1).copied().unwrap_or(0),
            alloc.get(2).copied().unwrap_or(0),
        )
    };

    Ok(if cod_cash_to_store_wallet {
        MixedTenderRefundPlan {
            cash_refund_minor: 0,
            store_credit_refund_minor: raw_cash,
            gift_card_refund_minor: gc,
            loyalty_points_refund_minor: lp,
        }
    } else {
        MixedTenderRefundPlan {
            cash_refund_minor: raw_cash,
            store_credit_refund_minor: 0,
            gift_card_refund_minor: gc,
            loyalty_points_refund_minor: lp,
        }
    })
}
