//! Exact decimal pivot FX engine (`rust_decimal`), cash rounding, OpenExchangeRates / USD-quote
//! feed ingestion, and fail-closed Multi-Currency Processing (`MCP`) settlement guards.

use crate::catalog::find_currency_seed;
use crate::models::{
    CurrencyRateFactorDto, FxConversionOutcome, FxQuoteRecordDto, McpAuthorizedSettlement,
    McpCaptureHistoryItem, McpCaptureStatus, McpSettlementAmount, UpsertFxRateInput,
};
use crate::repository::CurrencyRepository;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::HashMap;
use std::str::FromStr;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{Actor, CurrencyCode, EngineError, Paise, RequestContext};
use storeos_mod_common::{guard_write, OutboxMutation};

pub struct FxExchangeTable {
    pub base_currency: CurrencyCode,
    pub rates: HashMap<CurrencyCode, CurrencyRateFactorDto>,
    pub expires_at_ms: i64,
}

impl FxExchangeTable {
    /// Converts `amount_minor` across currencies using `from -> base -> to` pivot decimal math,
    /// enforcing target decimal digits (`0/2/3/4`), cash rounding (`CHF 0.05`), and D1 `2^53 - 1` bounds.
    pub fn convert_minor(
        &self,
        from_currency: CurrencyCode,
        to_currency: CurrencyCode,
        amount_minor: i64,
        now_ms: i64,
    ) -> Result<FxConversionOutcome, EngineError> {
        self.convert_minor_with_rounding_override(from_currency, to_currency, amount_minor, now_ms, None)
    }

    pub fn convert_minor_with_rounding_override(
        &self,
        from_currency: CurrencyCode,
        to_currency: CurrencyCode,
        amount_minor: i64,
        now_ms: i64,
        rounding_override_minor_units: Option<u32>,
    ) -> Result<FxConversionOutcome, EngineError> {
        if now_ms > self.expires_at_ms {
            return Err(EngineError::Validation {
                code: "FX_RATES_EXPIRED",
                message: "Stored FX conversion rates have expired and must be refreshed".to_string(),
            });
        }
        Paise(amount_minor).validate_d1_safe()?;
        let effective_rounding =
            rounding_override_minor_units.unwrap_or_else(|| rounding_units_for(to_currency));

        let rounded_minor = if from_currency == to_currency {
            apply_cash_rounding(amount_minor, effective_rounding)?
        } else {
            let from_major = Decimal::from_i128_with_scale(
                i128::from(amount_minor),
                u32::from(from_currency.decimal_digits()),
            );

            let base_major = if from_currency == self.base_currency {
                from_major
            } else {
                let factor = self.rates.get(&from_currency).ok_or_else(|| {
                    EngineError::Validation {
                        code: "FX_UNSUPPORTED_SOURCE_CURRENCY",
                        message: format!("FX rate missing for source currency '{from_currency}'"),
                    }
                })?;
                if factor.from_factor <= Decimal::ZERO {
                    return Err(EngineError::Validation {
                        code: "INVALID_FX_FACTOR",
                        message: format!("FX from_factor for '{from_currency}' must be positive"),
                    });
                }
                from_major
                    .checked_mul(factor.from_factor)
                    .ok_or(EngineError::MathOverflow)?
            };

            let target_major = if to_currency == self.base_currency {
                base_major
            } else {
                let factor = self.rates.get(&to_currency).ok_or_else(|| {
                    EngineError::Validation {
                        code: "FX_UNSUPPORTED_TARGET_CURRENCY",
                        message: format!("FX rate missing for target currency '{to_currency}'"),
                    }
                })?;
                if factor.to_factor <= Decimal::ZERO {
                    return Err(EngineError::Validation {
                        code: "INVALID_FX_FACTOR",
                        message: format!("FX to_factor for '{to_currency}' must be positive"),
                    });
                }
                base_major
                    .checked_mul(factor.to_factor)
                    .ok_or(EngineError::MathOverflow)?
            };

            let target_dp = u32::from(to_currency.decimal_digits());
            let rounded_major =
                target_major.round_dp_with_strategy(target_dp, RoundingStrategy::MidpointAwayFromZero);
            let scale_dec = Decimal::from(to_currency.minor_unit_scale());
            let target_minor_dec = rounded_major
                .checked_mul(scale_dec)
                .ok_or(EngineError::MathOverflow)?
                .trunc();

            let minor_i128 = decimal_whole_to_i128(target_minor_dec)?;
            let minor_i64 = i64::try_from(minor_i128).map_err(|_| EngineError::MathOverflow)?;
            Paise(minor_i64).validate_d1_safe()?;
            return build_fx_outcome(
                from_currency,
                to_currency,
                self.base_currency,
                amount_minor,
                minor_i64,
                apply_cash_rounding(minor_i64, effective_rounding)?,
            );
        };

        build_fx_outcome(
            from_currency,
            to_currency,
            self.base_currency,
            amount_minor,
            amount_minor,
            rounded_minor,
        )
    }
}

/// Applies nearest cash-rounding increment in minor units (`rounding_minor_units == 5` for `CHF 0.05`).
pub fn apply_cash_rounding(
    amount_minor: i64,
    rounding_minor_units: u32,
) -> Result<i64, EngineError> {
    Paise(amount_minor).validate_d1_safe()?;
    if rounding_minor_units <= 1 {
        return Ok(amount_minor);
    }
    let inc = i128::from(rounding_minor_units);
    let val = i128::from(amount_minor);
    let half = inc / 2;
    let rounded = if val >= 0 {
        ((val + half) / inc) * inc
    } else {
        ((val - half) / inc) * inc
    };
    let res = i64::try_from(rounded).map_err(|_| EngineError::MathOverflow)?;
    Paise(res).validate_d1_safe()?;
    Ok(res)
}

/// Parses standard OpenExchangeRates `rates` (`{"INR":"84.50"}`) or prefixed `quotes` (`{"USDINR":"84.50"}`),
/// skipping zero/invalid ratios safely without panicking on division by zero.
pub fn build_fx_inputs_from_provider_map(
    base_currency: CurrencyCode,
    raw_rates: &HashMap<String, String>,
    quote_prefix: Option<&str>,
    source: &str,
    expires_at_ms: i64,
) -> Result<Vec<UpsertFxRateInput>, EngineError> {
    let mut out = Vec::with_capacity(raw_rates.len() + 1);
    out.push(UpsertFxRateInput {
        base_currency: base_currency.as_str().to_string(),
        target_currency: base_currency.as_str().to_string(),
        to_factor: Decimal::ONE,
        from_factor: Some(Decimal::ONE),
        source: Some(source.to_string()),
        expires_at_ms,
    });

    for (raw_key, raw_rate) in raw_rates {
        let code_slice = match quote_prefix {
            Some(prefix) => raw_key.trim().strip_prefix(prefix).unwrap_or(raw_key.trim()),
            None => raw_key.trim(),
        };
        let Ok(target) = CurrencyCode::parse(code_slice) else {
            continue;
        };
        if target == base_currency {
            continue;
        }
        let Ok(to_factor) = Decimal::from_str(raw_rate.trim()) else {
            continue;
        };
        if to_factor <= Decimal::ZERO {
            continue;
        }
        let Some(from_factor) = Decimal::ONE.checked_div(to_factor) else {
            continue;
        };
        out.push(UpsertFxRateInput {
            base_currency: base_currency.as_str().to_string(),
            target_currency: target.as_str().to_string(),
            to_factor,
            from_factor: Some(from_factor),
            source: Some(source.to_string()),
            expires_at_ms,
        });
    }
    Ok(out)
}

pub async fn upsert_fx_rates(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    inputs: Vec<UpsertFxRateInput>,
    now_ms: i64,
) -> Result<Vec<FxQuoteRecordDto>, EngineError> {
    guard_write(ctx, &ctx.shop_id, "currency", "update")?;
    if inputs.is_empty() {
        return Ok(Vec::new());
    }

    let mut stmts = Vec::with_capacity(inputs.len());
    let mut out = Vec::with_capacity(inputs.len());

    for item in inputs {
        let base_currency = CurrencyCode::parse(&item.base_currency)?;
        let target_currency = CurrencyCode::parse(&item.target_currency)?;
        if item.to_factor <= Decimal::ZERO {
            return Err(EngineError::Validation {
                code: "INVALID_FX_RATE",
                message: format!("FX rate for '{target_currency}' must be strictly positive"),
            });
        }
        let from_factor = match item.from_factor {
            Some(f) if f > Decimal::ZERO => f,
            Some(_) => {
                return Err(EngineError::Validation {
                    code: "INVALID_FX_RATE",
                    message: format!(
                        "FX inverse factor for '{target_currency}' must be strictly positive"
                    ),
                });
            }
            None => Decimal::ONE
                .checked_div(item.to_factor)
                .ok_or(EngineError::MathOverflow)?,
        };
        if item.expires_at_ms < now_ms {
            return Err(EngineError::Validation {
                code: "FX_EXPIRY_IN_PAST",
                message: "FX quote expires_at_ms cannot already be expired".to_string(),
            });
        }
        let source = item
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("manual")
            .to_string();

        stmts.push(SqlStmt::new(
            "INSERT INTO fx_exchange_rates (shop_id, base_currency, target_currency, to_factor_str, from_factor_str, source, expires_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(shop_id, base_currency, target_currency) DO UPDATE SET
                to_factor_str = excluded.to_factor_str,
                from_factor_str = excluded.from_factor_str,
                source = excluded.source,
                expires_at_ms = excluded.expires_at_ms,
                updated_at_ms = excluded.updated_at_ms",
            vec![
                (&ctx.shop_id).into(),
                base_currency.as_str().into(),
                target_currency.as_str().into(),
                item.to_factor.to_string().into(),
                from_factor.to_string().into(),
                source.clone().into(),
                item.expires_at_ms.into(),
                now_ms.into(),
            ],
        ));
        out.push(FxQuoteRecordDto {
            shop_id: ctx.shop_id.clone(),
            base_currency,
            target_currency,
            to_factor: item.to_factor,
            from_factor,
            source,
            expires_at_ms: item.expires_at_ms,
            updated_at_ms: now_ms,
        });
    }

    CurrencyRepository::commit_chunked_batches(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "currency.fx_rates_synced",
            serde_json::json!({ "shop_id": ctx.shop_id, "count": out.len() }),
        ),
        now_ms,
    )
    .await?;

    Ok(out)
}

/// Rejects Multi-Currency Processing (`MCP`) settlement mutations submitted by client/storefront actors.
pub fn validate_merchant_only_mcp_update(
    actor: &Actor,
    has_mcp_payload: bool,
    operation: &str,
) -> Result<(), EngineError> {
    if !has_mcp_payload {
        return Ok(());
    }
    if matches!(actor, Actor::PublishableStorefront { .. }) {
        return Err(EngineError::Forbidden {
            resource: "multi_currency_processing".to_string(),
            operation: format!("client_actor_blocked:{operation}"),
        });
    }
    Ok(())
}

/// Resolves and verifies a multi-currency capture/refund leg against the authorized settlement
/// ceiling, excluding failed previous captures while accounting for charged/pending/started legs.
pub fn validate_mcp_settlement_operation(
    connector_supports_mcp: bool,
    authorized_mcp: Option<&McpAuthorizedSettlement>,
    requested_mcp: Option<&McpSettlementAmount>,
    previous_captures: &[McpCaptureHistoryItem],
) -> Result<Option<McpSettlementAmount>, EngineError> {
    match (connector_supports_mcp, authorized_mcp, requested_mcp) {
        (false, _, Some(_)) => Err(EngineError::Validation {
            code: "MCP_NOT_SUPPORTED_BY_CONNECTOR",
            message: "Selected payment connector does not support multi-currency processing"
                .to_string(),
        }),
        (false, _, None) | (true, None, None) => Ok(None),
        (true, None, Some(_)) => Err(EngineError::Validation {
            code: "MCP_NOT_INITIALIZED_ON_PAYMENT",
            message: "Payment does not have authorized multi-currency processing settlement data"
                .to_string(),
        }),
        (true, Some(_), None) => Err(EngineError::Validation {
            code: "MCP_SETTLEMENT_REQUIRED",
            message: "Capture/refund of multi-currency payment requires settlement amount and currency"
                .to_string(),
        }),
        (true, Some(auth), Some(req)) => {
            if req.currency != auth.currency {
                return Err(EngineError::Validation {
                    code: "MCP_SETTLEMENT_CURRENCY_MISMATCH",
                    message: format!(
                        "Settlement currency '{}' must match authorized settlement currency '{}'",
                        req.currency, auth.currency
                    ),
                });
            }
            if req.amount_minor.0 <= 0 {
                return Err(EngineError::Validation {
                    code: "MCP_INVALID_SETTLEMENT_AMOUNT",
                    message: "Settlement amount must be strictly positive".to_string(),
                });
            }
            let remaining = compute_remaining_settlement_balance(auth, previous_captures)?;
            if req.amount_minor.0 > remaining.0 {
                return Err(EngineError::Validation {
                    code: "MCP_SETTLEMENT_CEILING_EXCEEDED",
                    message: "Cumulative multi-currency settlement captures exceed authorized settlement amount"
                        .to_string(),
                });
            }
            Ok(Some(req.clone()))
        }
    }
}

fn compute_remaining_settlement_balance(
    authorized: &McpAuthorizedSettlement,
    previous_captures: &[McpCaptureHistoryItem],
) -> Result<Paise, EngineError> {
    let mut remaining = authorized.amount_minor;
    for cap in previous_captures {
        if cap.status == McpCaptureStatus::Failed {
            continue;
        }
        let leg = cap.settlement.as_ref().ok_or_else(|| EngineError::Validation {
            code: "MCP_MISSING_RESERVED_SETTLEMENT",
            message: "Reserved multi-currency capture record is missing settlement amount"
                .to_string(),
        })?;
        if leg.currency != authorized.currency || leg.amount_minor.0 <= 0 {
            return Err(EngineError::Validation {
                code: "MCP_CORRUPT_SETTLEMENT_LEDGER",
                message: "Invalid currency or non-positive settlement amount in capture history"
                    .to_string(),
            });
        }
        remaining = remaining.checked_sub(leg.amount_minor)?;
        if remaining.0 < 0 {
            return Err(EngineError::Validation {
                code: "MCP_SETTLEMENT_CEILING_EXCEEDED",
                message: "Stored multi-currency capture reservations exceed settlement ceiling"
                    .to_string(),
            });
        }
    }
    Ok(remaining)
}

fn decimal_whole_to_i128(val: Decimal) -> Result<i128, EngineError> {
    let divisor = 10_i128.pow(val.scale());
    val.mantissa()
        .checked_div(divisor)
        .ok_or(EngineError::MathOverflow)
}

fn rounding_units_for(code: CurrencyCode) -> u32 {
    find_currency_seed(code.as_str())
        .map(|s| s.rounding_minor_units)
        .unwrap_or(0)
}

fn build_fx_outcome(
    from_currency: CurrencyCode,
    to_currency: CurrencyCode,
    base_currency: CurrencyCode,
    input_minor: i64,
    converted_minor: i64,
    rounded_minor: i64,
) -> Result<FxConversionOutcome, EngineError> {
    Ok(FxConversionOutcome {
        from_currency,
        to_currency,
        base_currency,
        input_minor,
        converted_minor,
        rounded_minor,
        formatted_input: from_currency.format_minor_amount(input_minor)?,
        formatted_output: to_currency.format_minor_amount(rounded_minor)?,
        to_decimal_digits: to_currency.decimal_digits(),
    })
}
