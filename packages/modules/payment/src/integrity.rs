//! Connector-agnostic Response Integrity Guards (`AmountMismatchTolerance` + Currency +
//! Transaction ID verification), Exact Minor/Major Decimal Conversions, and Gateway Fee Math.

use rust_decimal::Decimal;
use std::str::FromStr;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmountMismatchTolerance {
    pub allow_lower: bool,
    pub allow_higher: bool,
}

impl AmountMismatchTolerance {
    pub const fn strict() -> Self {
        Self {
            allow_lower: false,
            allow_higher: false,
        }
    }

    pub const fn partial_auth() -> Self {
        Self {
            allow_lower: true,
            allow_higher: false,
        }
    }

    pub const fn overcapture() -> Self {
        Self {
            allow_lower: false,
            allow_higher: true,
        }
    }

    pub const fn permits(self, expected: i64, actual: i64) -> bool {
        actual == expected
            || (self.allow_lower && actual < expected)
            || (self.allow_higher && actual > expected)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegritySpec {
    pub expected_amount_minor: i64,
    pub expected_currency: CurrencyCode,
    pub expected_connector_tx_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayReportedAmounts {
    pub actual_amount_minor: i64,
    pub actual_currency: CurrencyCode,
    pub connector_tx_id: Option<String>,
}

/// Fail-closed integrity check comparing gateway response or webhook values against our request:
/// rejects currency swaps, tampered amounts outside explicit tolerance, or tx ID mismatches.
pub fn verify_gateway_integrity(
    spec: &IntegritySpec,
    reported: &GatewayReportedAmounts,
    tolerance: AmountMismatchTolerance,
) -> Result<(), EngineError> {
    if spec.expected_currency != reported.actual_currency {
        return Err(EngineError::CurrencyMismatch {
            expected: spec.expected_currency.as_str().to_string(),
            got: reported.actual_currency.as_str().to_string(),
        });
    }
    if reported.actual_amount_minor < 0 || !tolerance.permits(spec.expected_amount_minor, reported.actual_amount_minor) {
        return Err(EngineError::PriceTampered {
            expected_minor: spec.expected_amount_minor,
            got_minor: reported.actual_amount_minor,
        });
    }
    if let (Some(exp_tx), Some(got_tx)) = (
        spec.expected_connector_tx_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        reported
            .connector_tx_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) && exp_tx != got_tx
    {
        return Err(EngineError::Validation {
            code: "GATEWAY_TX_ID_MISMATCH",
            message: format!("Gateway transaction ID mismatch: expected '{exp_tx}', got '{got_tx}'"),
        });
    }
    Ok(())
}

/// Parses a gateway's major-unit decimal string (e.g. PayPal `"125.50"`, bKash `"1250.00"`,
/// `KWD` `"1.250"`, `JPY` `"500"`) into exact D1-safe minor integer units using `rust_decimal` (zero floats!).
pub fn parse_major_decimal_to_minor(
    raw_major: &str,
    currency: CurrencyCode,
) -> Result<Paise, EngineError> {
    let trimmed = raw_major.trim();
    if trimmed.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_GATEWAY_AMOUNT",
            message: "Gateway amount string cannot be empty".to_string(),
        });
    }
    let dec = Decimal::from_str(trimmed).map_err(|_| EngineError::Validation {
        code: "INVALID_GATEWAY_DECIMAL",
        message: format!("Malformed gateway decimal amount '{trimmed}'"),
    })?;
    let scale_factor = Decimal::from(currency.minor_unit_scale());
    let scaled = dec
        .checked_mul(scale_factor)
        .ok_or(EngineError::MathOverflow)?
        .round();
    let minor_i64 = i64::try_from(scaled.mantissa() / 10_i128.pow(scaled.scale()))
        .map_err(|_| EngineError::MathOverflow)?;
    Paise(minor_i64).validate_d1_safe()
}

/// Computes optional convenience fee surcharge in minor units using checked `i128` half-up math.
pub fn compute_gateway_fee_minor(
    base_amount: Paise,
    pass_fee_to_buyer: bool,
    fee_bps: u32,
) -> Result<Paise, EngineError> {
    base_amount.validate_d1_safe()?;
    if !pass_fee_to_buyer || fee_bps == 0 {
        return Ok(Paise(0));
    }
    if fee_bps > 1_500 {
        return Err(EngineError::Validation {
            code: "EXCESSIVE_GATEWAY_FEE_BPS",
            message: "Gateway fee surcharge cannot exceed 1500 bps (15%)".to_string(),
        });
    }
    let numerator = i128::from(base_amount.0)
        .checked_mul(i128::from(fee_bps))
        .ok_or(EngineError::MathOverflow)?;
    let fee_i128 = (numerator + 5_000) / 10_000;
    let fee_i64 = i64::try_from(fee_i128).map_err(|_| EngineError::MathOverflow)?;
    Paise(fee_i64).validate_d1_safe()
}
