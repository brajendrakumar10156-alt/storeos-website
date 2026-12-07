//! Multi-Gateway Intelligent Routing & Circuit-Breaker Failover:
//! combines Lowest-Fee, Priority-List, Deterministic Volume-Split, Success-Rate weighting,
//! South Asia currency/country affinity (`INR -> Razorpay/PhonePe/Paytm/Cashfree/COD`,
//! `BDT -> bKash/SSLCommerz/COD`, Global -> `Stripe/Adyen/PayPal`), and `InMemorySemianBreaker`.

use crate::models::{GatewayCode, GatewayProviderConfigDto};
use serde::{Deserialize, Serialize};
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::types::{CurrencyCode, EngineError, LinearizableKey, ShopId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RoutingAlgorithm {
    LowestFeeBps,
    PriorityOrder,
    VolumeSplit,
    SuccessRateWeighted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GatewayRouteCandidate {
    pub provider_id: String,
    pub fee_bps: u32,
    pub priority_rank: i32,
    pub volume_weight: u16,
    pub recent_success_rate_bps: u32,
}

impl From<&GatewayProviderConfigDto> for GatewayRouteCandidate {
    fn from(cfg: &GatewayProviderConfigDto) -> Self {
        Self {
            provider_id: cfg.provider_id.clone(),
            fee_bps: cfg.fee_bps,
            priority_rank: cfg.priority_rank,
            volume_weight: 100,
            recent_success_rate_bps: 9_800,
        }
    }
}

/// Orders healthy gateway candidates using the selected algorithm + currency affinity while
/// automatically skipping any provider whose `Semian` circuit breaker is currently `Open`.
pub fn plan_failover_chain(
    shop_id: &ShopId,
    currency: CurrencyCode,
    candidates: &[GatewayRouteCandidate],
    algorithm: RoutingAlgorithm,
    breaker: Option<&InMemorySemianBreaker>,
    deterministic_seed: u64,
    now_secs: u64,
) -> Result<Vec<GatewayRouteCandidate>, EngineError> {
    if candidates.is_empty() {
        return Err(EngineError::Validation {
            code: "NO_PAYMENT_GATEWAYS",
            message: "No payment gateways are enabled for this store/region".to_string(),
        });
    }

    let mut ranked: Vec<GatewayRouteCandidate> = candidates.to_vec();
    match algorithm {
        RoutingAlgorithm::LowestFeeBps => {
            ranked.sort_by(|a, b| {
                a.fee_bps
                    .cmp(&b.fee_bps)
                    .then_with(|| a.priority_rank.cmp(&b.priority_rank))
                    .then_with(|| a.provider_id.cmp(&b.provider_id))
            });
        }
        RoutingAlgorithm::PriorityOrder => {
            ranked.sort_by(|a, b| {
                let aff_a = currency_affinity_rank(currency, &a.provider_id);
                let aff_b = currency_affinity_rank(currency, &b.provider_id);
                a.priority_rank
                    .cmp(&b.priority_rank)
                    .then_with(|| aff_a.cmp(&aff_b))
                    .then_with(|| a.fee_bps.cmp(&b.fee_bps))
            });
        }
        RoutingAlgorithm::SuccessRateWeighted => {
            ranked.sort_by(|a, b| {
                b.recent_success_rate_bps
                    .cmp(&a.recent_success_rate_bps)
                    .then_with(|| a.fee_bps.cmp(&b.fee_bps))
                    .then_with(|| a.priority_rank.cmp(&b.priority_rank))
            });
        }
        RoutingAlgorithm::VolumeSplit => {
            ranked.sort_by(|a, b| {
                a.priority_rank
                    .cmp(&b.priority_rank)
                    .then_with(|| a.provider_id.cmp(&b.provider_id))
            });
            let total_w: u64 = ranked.iter().map(|c| u64::from(c.volume_weight.max(1))).sum();
            if total_w > 0 && ranked.len() > 1 {
                let pick = deterministic_seed % total_w;
                let mut acc = 0_u64;
                let mut primary_idx = 0_usize;
                for (idx, item) in ranked.iter().enumerate() {
                    acc += u64::from(item.volume_weight.max(1));
                    if pick < acc {
                        primary_idx = idx;
                        break;
                    }
                }
                if primary_idx > 0 {
                    let chosen = ranked.remove(primary_idx);
                    ranked.insert(0, chosen);
                }
            }
        }
    }

    let Some(brk) = breaker else {
        return Ok(ranked);
    };

    let mut healthy = Vec::with_capacity(ranked.len());
    let mut last_circuit_err: Option<EngineError> = None;
    for cand in ranked {
        let safe_scope = sanitize_breaker_scope(&cand.provider_id);
        let key = LinearizableKey::RateLimit {
            shop_id: shop_id.clone(),
            scope: "pg".to_string(),
            subject: safe_scope,
        }
        .to_scoped_key()?;
        match brk.allow(key.as_str(), now_secs) {
            Ok(()) => healthy.push(cand),
            Err(err) => last_circuit_err = Some(err),
        }
    }

    if healthy.is_empty() {
        return Err(last_circuit_err.unwrap_or(EngineError::CircuitOpen {
            dependency: "payment_gateway".to_string(),
            retry_after_secs: 30,
        }));
    }
    Ok(healthy)
}

fn currency_affinity_rank(currency: CurrencyCode, provider_id: &str) -> u8 {
    let Ok((code, _)) = GatewayCode::parse_id(provider_id) else {
        return 50;
    };
    match currency.as_str() {
        "INR" => match code {
            GatewayCode::Razorpay => 0,
            GatewayCode::PhonePe => 1,
            GatewayCode::Cashfree => 2,
            GatewayCode::Paytm => 3,
            GatewayCode::Easebuzz => 4,
            GatewayCode::Cod => 10,
            _ => 20,
        },
        "BDT" => match code {
            GatewayCode::Bkash => 0,
            GatewayCode::SslCommerz => 1,
            GatewayCode::Cod => 5,
            GatewayCode::Stripe => 15,
            _ => 25,
        },
        "NPR" | "PKR" => match code {
            GatewayCode::Cod => 0,
            GatewayCode::CustomUniversal => 2,
            GatewayCode::Stripe => 5,
            GatewayCode::PayPal => 6,
            _ => 20,
        },
        _ => match code {
            GatewayCode::Stripe => 0,
            GatewayCode::Adyen => 1,
            GatewayCode::PayPal => 2,
            GatewayCode::Razorpay => 10,
            GatewayCode::Cod => 15,
            _ => 20,
        },
    }
}

pub fn sanitize_breaker_scope(provider_id: &str) -> String {
    provider_id
        .trim()
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') {
                char::from(b.to_ascii_uppercase())
            } else {
                '_'
            }
        })
        .collect()
}
