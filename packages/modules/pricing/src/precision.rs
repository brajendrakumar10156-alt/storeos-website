//! Zero-float `rust_decimal` monetary parsing, `0/2/3/4` decimal scaling, formula
//! pipeline (`Fixed | DiscountBps | MarkupBps | CostPlus`, round-before-surcharge),
//! universal currency charm endings, cross-zone tax stripping, and HMAC quote sealing.

use crate::models::{CalculatedPriceDto, CurrencyPricingRuleDto, FormulaMode};
use rust_decimal::{Decimal, RoundingStrategy};
use storeos_kernel::security::hmac::{compute_hmac_sha256_hex, verify_hmac_sha256_hex};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise, ShopId};

const BPS_DENOM: i64 = 10_000;

/// Strictly parses a major decimal string (`"499.00"`, `"500"` for JPY, `"1.250"` for KWD,
/// `"2.5000"` for CLF) into exact minor-unit `i64`, rejecting negatives and sub-minor precision.
pub fn parse_major_decimal_strict(
    raw: &str,
    currency: CurrencyCode,
) -> Result<(i64, String), EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 || trimmed.contains(['e', 'E', '+']) {
        return Err(EngineError::Validation {
            code: "INVALID_DECIMAL_AMOUNT",
            message: format!("Invalid monetary decimal amount '{trimmed}'"),
        });
    }
    let dec = Decimal::from_str_exact(trimmed).map_err(|_| EngineError::Validation {
        code: "INVALID_DECIMAL_AMOUNT",
        message: format!("Malformed decimal amount '{trimmed}'"),
    })?;
    if dec.is_sign_negative() {
        return Err(EngineError::Validation {
            code: "NEGATIVE_AMOUNT_FORBIDDEN",
            message: "Monetary amount cannot be negative".to_string(),
        });
    }
    let scale = Decimal::from(currency.minor_unit_scale());
    let scaled = dec.checked_mul(scale).ok_or(EngineError::MathOverflow)?;
    if scaled.fract() != Decimal::ZERO {
        return Err(EngineError::Validation {
            code: "SUB_MINOR_PRECISION_FORBIDDEN",
            message: format!(
                "Amount '{trimmed}' exceeds {} decimal places allowed for {currency}",
                currency.decimal_digits()
            ),
        });
    }
    let minor = decimal_trunc_to_i64(scaled)?;
    Paise(minor).validate_d1_safe()?;
    let canonical = currency.format_minor_amount(minor)?;
    Ok((minor, canonical))
}

/// Resolves an upsert price input from either `amount_major_str` or `amount_minor`.
/// When both are supplied, verifies exact equivalence (fail-closed against tamper/drift).
pub fn resolve_upsert_amount(
    currency: CurrencyCode,
    amount_major_str: Option<&str>,
    amount_minor: Option<i64>,
) -> Result<(i64, String), EngineError> {
    match (amount_major_str, amount_minor) {
        (Some(raw), Some(minor)) => {
            let (parsed, canonical) = parse_major_decimal_strict(raw, currency)?;
            if parsed != minor {
                return Err(EngineError::Validation {
                    code: "AMOUNT_REPRESENTATION_MISMATCH",
                    message: format!(
                        "Decimal string '{raw}' resolves to {parsed} minor units, mismatches {minor}"
                    ),
                });
            }
            Ok((parsed, canonical))
        }
        (Some(raw), None) => parse_major_decimal_strict(raw, currency),
        (None, Some(minor)) => {
            if minor < 0 {
                return Err(EngineError::Validation {
                    code: "NEGATIVE_AMOUNT_FORBIDDEN",
                    message: "Monetary amount cannot be negative".to_string(),
                });
            }
            Paise(minor).validate_d1_safe()?;
            let canonical = currency.format_minor_amount(minor)?;
            Ok((minor, canonical))
        }
        (None, None) => Err(EngineError::Validation {
            code: "MISSING_PRICE_AMOUNT",
            message: "Either amount_major_str or amount_minor must be provided".to_string(),
        }),
    }
}

/// Applies the deterministic formula pipeline:
/// `Fixed | DiscountBps | MarkupBps | CostPlus` -> `round_multiple` BEFORE surcharge -> surcharge.
pub fn apply_formula_pipeline(
    stored_minor: i64,
    reference_base_minor: Option<i64>,
    cost_minor: Option<i64>,
    mode: FormulaMode,
    formula_bps: i64,
    round_multiple: Option<i64>,
    surcharge_minor: i64,
) -> Result<i64, EngineError> {
    Paise(stored_minor).validate_d1_safe()?;
    let pre_round = match mode {
        FormulaMode::Fixed => stored_minor,
        FormulaMode::DiscountBps => {
            let base = reference_base_minor.unwrap_or(stored_minor);
            if !(0..=BPS_DENOM).contains(&formula_bps) {
                return Err(EngineError::Validation {
                    code: "INVALID_FORMULA_BPS",
                    message: "Discount formula_bps must be within 0..=10000".to_string(),
                });
            }
            mul_bps_factor_rounded(base, BPS_DENOM - formula_bps)?
        }
        FormulaMode::MarkupBps => {
            let base = reference_base_minor.unwrap_or(stored_minor);
            if !(-BPS_DENOM..=100_000).contains(&formula_bps) {
                return Err(EngineError::Validation {
                    code: "INVALID_FORMULA_BPS",
                    message: "Markup formula_bps out of safe range -10000..=100000".to_string(),
                });
            }
            mul_bps_factor_rounded(base, BPS_DENOM + formula_bps)?
        }
        FormulaMode::CostPlus => {
            let cost = cost_minor.ok_or_else(|| EngineError::Validation {
                code: "MISSING_COST_FOR_COST_PLUS",
                message: "COST_PLUS formula requires cost_minor to be set".to_string(),
            })?;
            if !(0..=100_000).contains(&formula_bps) {
                return Err(EngineError::Validation {
                    code: "INVALID_FORMULA_BPS",
                    message: "CostPlus formula_bps must be within 0..=100000".to_string(),
                });
            }
            mul_bps_factor_rounded(cost, BPS_DENOM + formula_bps)?
        }
    };

    let rounded = match round_multiple {
        Some(mult) if mult > 1 => round_to_nearest_multiple(pre_round, mult)?,
        Some(mult) if mult <= 0 => {
            return Err(EngineError::Validation {
                code: "INVALID_ROUND_MULTIPLE",
                message: "formula_round_multiple must be > 0".to_string(),
            });
        }
        _ => pre_round,
    };

    let with_surcharge = rounded
        .checked_add(surcharge_minor)
        .ok_or(EngineError::MathOverflow)?;
    if with_surcharge < 0 {
        return Err(EngineError::Validation {
            code: "NEGATIVE_FORMULA_PRICE",
            message: "Formula output + surcharge cannot be negative".to_string(),
        });
    }
    Paise(with_surcharge).validate_d1_safe()?;
    Ok(with_surcharge)
}

/// Applies non-inflationary `.95` / `.99` psychological charm endings across `0/2/3/4`-decimal
/// currencies without ever rounding above `amount_minor` or collapsing small amounts to zero.
pub fn apply_charm_ending_universal(
    amount_minor: i64,
    currency: CurrencyCode,
    rule: Option<&CurrencyPricingRuleDto>,
) -> Result<i64, EngineError> {
    Paise(amount_minor).validate_d1_safe()?;
    let Some(r) = rule else {
        return Ok(amount_minor);
    };
    if !r.is_enabled {
        return Ok(amount_minor);
    }
    let Some(charm) = r.charm_ending_minor else {
        return Ok(amount_minor);
    };
    let scale = i64::from(currency.minor_unit_scale());
    let bucket = if scale == 1 {
        if charm >= 10 { 100 } else { 10 }
    } else {
        scale
    };
    if charm < 0 || charm >= bucket {
        return Err(EngineError::Validation {
            code: "INVALID_CHARM_ENDING",
            message: format!("charm_ending_minor {charm} must satisfy 0 <= charm < {bucket}"),
        });
    }
    if amount_minor <= bucket {
        return Ok(amount_minor);
    }
    let whole_buckets = amount_minor / bucket;
    let candidate = whole_buckets
        .checked_mul(bucket)
        .and_then(|v| v.checked_add(charm))
        .ok_or(EngineError::MathOverflow)?;
    let adjusted = if candidate <= amount_minor {
        candidate
    } else if whole_buckets >= 1 {
        (whole_buckets - 1) * bucket + charm
    } else {
        amount_minor
    };
    if adjusted <= 0 {
        return Ok(amount_minor);
    }
    Paise(adjusted).validate_d1_safe()?;
    Ok(adjusted)
}

/// Computes `(final_unit_minor, pre_tax_unit_minor)` using exact `Decimal` cross-zone tax stripping:
/// strips `default_tax_bps` from source inclusive price before reapplying `active_tax_bps`.
pub fn strip_and_reapply_tax_inclusive(
    unit_minor: i64,
    is_tax_inclusive: bool,
    default_tax_bps: i64,
    active_tax_bps: Option<i64>,
) -> Result<(i64, i64), EngineError> {
    Paise(unit_minor).validate_d1_safe()?;
    validate_bps_bound(default_tax_bps, "INVALID_DEFAULT_TAX_BPS")?;
    if let Some(act) = active_tax_bps {
        validate_bps_bound(act, "INVALID_ACTIVE_TAX_BPS")?;
    }
    if !is_tax_inclusive {
        return Ok((unit_minor, unit_minor));
    }

    let source_bps = if default_tax_bps > 0 {
        default_tax_bps
    } else {
        active_tax_bps.unwrap_or(0)
    };
    let pre_tax = if source_bps > 0 {
        div_bps_gross_rounded(unit_minor, source_bps)?
    } else {
        unit_minor
    };

    let dest_bps = active_tax_bps.unwrap_or(source_bps);
    let final_unit = if default_tax_bps > 0 && active_tax_bps.is_some() && dest_bps != default_tax_bps
    {
        mul_bps_factor_rounded(pre_tax, BPS_DENOM + dest_bps)?
    } else {
        unit_minor
    };
    Paise(final_unit).validate_d1_safe()?;
    Paise(pre_tax).validate_d1_safe()?;
    Ok((final_unit, pre_tax))
}

/// Suggests D2C COD-adjusted selling price solving `(cost + target_margin) / (1 - fee_bps / 10000)`.
pub fn suggest_cod_selling_price(
    cost_minor: i64,
    fee_bps: i64,
    target_margin_minor: i64,
) -> Result<i64, EngineError> {
    if cost_minor < 0 || target_margin_minor < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_COD_PRICING_INPUT",
            message: "cost_minor and target_margin_minor must be non-negative".to_string(),
        });
    }
    if !(0..BPS_DENOM).contains(&fee_bps) {
        return Err(EngineError::Validation {
            code: "INVALID_COD_FEE_BPS",
            message: "COD fee_bps must be within 0..10000".to_string(),
        });
    }
    let numerator = Decimal::from(
        cost_minor
            .checked_add(target_margin_minor)
            .ok_or(EngineError::MathOverflow)?,
    );
    let net_ratio = Decimal::from(BPS_DENOM - fee_bps) / Decimal::from(BPS_DENOM);
    let selling = (numerator / net_ratio)
        .round_dp_with_strategy(0, RoundingStrategy::AwayFromZero);
    let res = decimal_trunc_to_i64(selling)?;
    Paise(res).validate_d1_safe()?;
    Ok(res)
}

/// Seals a `CalculatedPriceDto` with HMAC-SHA256 bound to shop, variant quote, currency, qty & expiry.
pub fn seal_calculated_price_hmac(
    secret: &[u8],
    shop_id: &ShopId,
    dto: &mut CalculatedPriceDto,
    expires_at_ms: i64,
) -> Result<(), EngineError> {
    let payload = quote_hmac_payload(shop_id, dto, expires_at_ms);
    let sig = compute_hmac_sha256_hex(secret, payload.as_bytes())?;
    dto.quote_hmac = Some(sig);
    dto.quote_expires_at_ms = Some(expires_at_ms);
    Ok(())
}

/// Verifies constant-time quote integrity & expiry before checkout/payment acceptance.
pub fn verify_price_quote_hmac(
    secret: &[u8],
    shop_id: &ShopId,
    dto: &CalculatedPriceDto,
    now_ms: i64,
) -> Result<(), EngineError> {
    let sig = dto.quote_hmac.as_deref().ok_or_else(|| {
        EngineError::Unauthorized("Missing quote_hmac seal on calculated price".to_string())
    })?;
    let expires_at_ms = dto.quote_expires_at_ms.ok_or_else(|| {
        EngineError::Unauthorized("Missing quote_expires_at_ms on calculated price".to_string())
    })?;
    if now_ms > expires_at_ms {
        return Err(EngineError::Validation {
            code: "PRICE_QUOTE_EXPIRED",
            message: "Server price quote has expired and must be recalculated".to_string(),
        });
    }
    let payload = quote_hmac_payload(shop_id, dto, expires_at_ms);
    verify_hmac_sha256_hex(secret, payload.as_bytes(), sig)
}

pub fn mul_bps_factor_rounded(amount_minor: i64, factor_bps: i64) -> Result<i64, EngineError> {
    let val = Decimal::from(amount_minor)
        .checked_mul(Decimal::from(factor_bps))
        .ok_or(EngineError::MathOverflow)?
        / Decimal::from(BPS_DENOM);
    let rounded = val.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let res = decimal_trunc_to_i64(rounded)?;
    Paise(res).validate_d1_safe()?;
    Ok(res)
}

fn div_bps_gross_rounded(gross_minor: i64, tax_bps: i64) -> Result<i64, EngineError> {
    let denom = Decimal::from(BPS_DENOM + tax_bps) / Decimal::from(BPS_DENOM);
    let net = (Decimal::from(gross_minor) / denom)
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    decimal_trunc_to_i64(net)
}

fn round_to_nearest_multiple(val: i64, mult: i64) -> Result<i64, EngineError> {
    let q = (Decimal::from(val) / Decimal::from(mult))
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let q_i64 = decimal_trunc_to_i64(q)?;
    q_i64.checked_mul(mult).ok_or(EngineError::MathOverflow)
}

fn decimal_trunc_to_i64(val: Decimal) -> Result<i64, EngineError> {
    let scaled = val.trunc();
    let divisor = 10_i128.pow(scaled.scale());
    let whole = scaled
        .mantissa()
        .checked_div(divisor)
        .ok_or(EngineError::MathOverflow)?;
    i64::try_from(whole).map_err(|_| EngineError::MathOverflow)
}

fn validate_bps_bound(bps: i64, code: &'static str) -> Result<(), EngineError> {
    if !(0..=BPS_DENOM).contains(&bps) {
        return Err(EngineError::Validation {
            code,
            message: format!("Basis points {bps} must lie in 0..={BPS_DENOM}"),
        });
    }
    Ok(())
}

fn quote_hmac_payload(shop_id: &ShopId, dto: &CalculatedPriceDto, expires_at_ms: i64) -> String {
    let price_list_id = dto
        .calculated_price
        .as_ref()
        .and_then(|c| c.price_list_id.as_ref())
        .map_or("", |id| id.as_str());
    let cost_s = dto.cost_minor.map_or(String::new(), |v| v.to_string());
    let margin_s = dto.margin_minor.map_or(String::new(), |v| v.to_string());
    format!(
        "storeos:price_quote:v1:{shop_id}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{price_list_id}:{cost_s}:{margin_s}:{expires_at_ms}",
        dto.variant_id,
        dto.price_set_id,
        dto.currency_code,
        dto.quantity,
        dto.calculated_unit_minor,
        dto.line_total_minor,
        dto.pre_tax_unit_minor,
        dto.is_calculated_price_tax_inclusive,
        dto.fx_converted,
    )
}
