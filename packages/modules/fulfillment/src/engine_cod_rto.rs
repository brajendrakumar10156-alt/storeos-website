//! India COD RTO risk scorer (0..=100), Advance COD split, multi-carrier ranking & delivery hooks.

use crate::models::QuoteRankingStrategy;
use crate::models_logistics::{
    AdvanceCodKind, AdvanceCodPolicy, CarrierQuoteCandidate, CodSplitResult, RtoAssessment,
    RtoSignals, ScoredCourierQuote,
};
use crate::validators::validate_safe_paise;
use storeos_kernel::extensions::hooks::{CartSnapshot, CourierRateView, ExtensionRegistry};
use storeos_kernel::types::{EngineError, Paise, RequestContext};
use storeos_stock_location::pincode::{lookup_india_pincode, PincodeZone};

const MAX_SCORE: u16 = 100;

/// Scores Indian COD RTO risk (`0..=100`): `>= 80` auto-hides COD, `>= 50` prompts COD OTP.
pub fn assess_rto_risk(signals: &RtoSignals) -> RtoAssessment {
    let mut score: u16 = 0;
    let mut reasons = Vec::new();

    if signals.global_rto_hash_hit {
        score += 45;
        reasons.push("previous_rto_history".to_string());
    }
    if signals.high_risk_pincode {
        score += 25;
        reasons.push("high_rto_pincode_zone".to_string());
    }
    if signals.vague_landmark {
        score += 15;
        reasons.push("vague_landmark_hint".to_string());
    }
    if signals.order_total_minor.0 >= 500_000 {
        score += 15;
        reasons.push("high_value_cod_above_5000_inr".to_string());
    }
    if signals.night_order_hour {
        score += 10;
        reasons.push("late_night_impulse_window".to_string());
    }
    if signals.prior_buyer_cancel_count > 0 {
        let boost = u16::try_from(signals.prior_buyer_cancel_count.min(3) * 10).unwrap_or(30);
        score += boost;
        reasons.push("prior_buyer_cancellations".to_string());
    }

    let clamped = u8::try_from(score.min(MAX_SCORE)).unwrap_or(100);
    RtoAssessment {
        score: clamped,
        hide_cod: clamped >= 80,
        require_cod_otp: clamped >= 50,
        reasons,
    }
}

/// Computes integer-exact Advance COD split (`prepaid_now` + `collectable_cod == order_total`).
pub fn calculate_advance_cod_split(
    policy: &AdvanceCodPolicy,
    order_total: Paise,
) -> Result<CodSplitResult, EngineError> {
    let total = validate_safe_paise(order_total, "INVALID_ORDER_TOTAL")?;
    if total.0 == 0 {
        return Err(EngineError::Validation {
            code: "ZERO_COD_ORDER_TOTAL",
            message: "Cannot split zero-value COD order".to_string(),
        });
    }
    if policy.gateway_fee_bps > 1_500 {
        return Err(EngineError::Validation {
            code: "INVALID_GATEWAY_FEE_BPS",
            message: "Gateway fee bps must be <= 1500 (15%)".to_string(),
        });
    }

    let prepaid = match policy.kind {
        AdvanceCodKind::PercentageOfOrder { advance_bps } => {
            if advance_bps > 10_000 {
                return Err(EngineError::Validation {
                    code: "INVALID_ADVANCE_COD_BPS",
                    message: "Advance COD bps cannot exceed 10000".to_string(),
                });
            }
            total.mul_bps_half_up(u32::from(advance_bps))?
        }
        AdvanceCodKind::FixedAdvance { advance_minor } => {
            let clean = validate_safe_paise(advance_minor, "INVALID_ADVANCE_MINOR")?;
            Paise(clean.0.min(total.0))
        }
    };
    let collectable = total.checked_sub(prepaid)?;
    let gw_fee = prepaid.mul_bps_half_up(u32::from(policy.gateway_fee_bps))?;
    Ok(CodSplitResult {
        order_total: total,
        prepaid_now: prepaid,
        collectable_cod: collectable,
        estimated_gateway_fee: gw_fee,
    })
}

pub struct RankCarrierQuotesInput<'a> {
    pub destination_pincode: Option<&'a str>,
    pub cod_blocked_pins: &'a [String],
    pub is_cod_order: bool,
    pub strategy: QuoteRankingStrategy,
    pub candidates: &'a [CarrierQuoteCandidate],
    pub cart_snapshot: Option<&'a CartSnapshot>,
    pub extensions: Option<&'a ExtensionRegistry>,
}

/// Deterministically ranks carrier quotes across Cost, ETA, RTO bps, and Strategy hooks (`0` LLM cost).
pub fn rank_carrier_quotes(
    ctx: &RequestContext,
    input: RankCarrierQuotesInput<'_>,
) -> Result<Vec<ScoredCourierQuote>, EngineError> {
    let pin_info = match input.destination_pincode.map(str::trim).filter(|p| !p.is_empty()) {
        Some(pin) => {
            let info = lookup_india_pincode(pin, input.cod_blocked_pins)?;
            if input.is_cod_order && !info.cod_allowed {
                return Err(EngineError::Validation {
                    code: "COD_BLOCKED_PINCODE",
                    message: format!("COD is disabled for pincode {}", info.pincode),
                });
            }
            Some(info)
        }
        None => None,
    };

    let mut views: Vec<CourierRateView> = input
        .candidates
        .iter()
        .filter(|c| !input.is_cod_order || c.cod_supported)
        .map(|c| CourierRateView {
            id: c.provider_id.clone(),
            label: c.courier_name.clone(),
            fee: Paise(c.freight_cost.0.saturating_add(c.platform_fee.0)),
        })
        .collect();

    if let (Some(ext), Some(snap)) = (input.extensions, input.cart_snapshot) {
        ext.customize_delivery(ctx, snap, &mut views);
    }

    let mut scored = Vec::new();
    for view in views {
        let Some(orig) = input.candidates.iter().find(|c| c.provider_id == view.id) else {
            continue;
        };
        let total_cost = orig.freight_cost.checked_add(orig.platform_fee)?;
        let eta_penalty = i64::from(orig.eta_days) * 500;
        let rto_penalty = i64::from(orig.historical_rto_bps);
        let composite = match input.strategy {
            QuoteRankingStrategy::Cheapest => view.fee.0,
            QuoteRankingStrategy::Fastest => eta_penalty * 20 + view.fee.0,
            QuoteRankingStrategy::LowestRto => rto_penalty * 10 + view.fee.0,
            QuoteRankingStrategy::Balanced => view.fee.0 + eta_penalty + rto_penalty,
        };
        scored.push(ScoredCourierQuote {
            provider_id: orig.provider_id.clone(),
            courier_name: view.label,
            buyer_fee: Paise(view.fee.0.max(0)),
            total_freight_cost: total_cost,
            eta_days: orig.eta_days,
            zone: pin_info.as_ref().map(|p| p.zone),
            composite_score: composite,
            recommended: false,
        });
    }

    scored.sort_by_key(|q| (q.composite_score, q.eta_days, q.provider_id.clone()));
    if let Some(first) = scored.first_mut() {
        first.recommended = true;
    }
    Ok(scored)
}

pub fn zone_label(zone: PincodeZone) -> &'static str {
    match zone {
        PincodeZone::Metro => "METRO",
        PincodeZone::Standard => "STANDARD",
        PincodeZone::NorthEastAndJk => "NE_JK",
        PincodeZone::RemoteIsland => "REMOTE_ISLAND",
    }
}
