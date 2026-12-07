//! Zero-float SaaS unit economics helpers: MRR/ARR cadence normalization & IST day-key generation.

use chrono::Datelike;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use storeos_kernel::types::{EngineError, Paise};
use storeos_mod_common::billing_math::ms_to_local_dt;
use storeos_mod_common::{BillingInterval, IST_OFFSET_SECS};

/// Normalizes any recurring interval (`DAY`, `WEEK`, `MONTH`, `QUARTER`, `YEAR`) into monthly minor units.
pub fn normalize_recurring_to_monthly_minor(
    price_minor: Paise,
    interval: BillingInterval,
    interval_count: u32,
) -> Result<Paise, EngineError> {
    if price_minor.0 <= 0 {
        return Ok(Paise::ZERO);
    }
    if interval_count == 0 {
        return Err(EngineError::Validation {
            code: "INVALID_INTERVAL_COUNT",
            message: "interval_count must be >= 1".to_string(),
        });
    }
    let price = Decimal::from(price_minor.0);
    let count = Decimal::from(interval_count);
    let monthly = match interval {
        BillingInterval::Day => price
            .checked_mul(Decimal::from(30))
            .ok_or(EngineError::MathOverflow)?
            .checked_div(count)
            .ok_or(EngineError::MathOverflow)?,
        BillingInterval::Week => price
            .checked_mul(Decimal::from(52))
            .ok_or(EngineError::MathOverflow)?
            .checked_div(
                Decimal::from(12)
                    .checked_mul(count)
                    .ok_or(EngineError::MathOverflow)?,
            )
            .ok_or(EngineError::MathOverflow)?,
        BillingInterval::Month => price.checked_div(count).ok_or(EngineError::MathOverflow)?,
        BillingInterval::Quarter => price
            .checked_div(
                Decimal::from(3)
                    .checked_mul(count)
                    .ok_or(EngineError::MathOverflow)?,
            )
            .ok_or(EngineError::MathOverflow)?,
        BillingInterval::Year => price
            .checked_div(
                Decimal::from(12)
                    .checked_mul(count)
                    .ok_or(EngineError::MathOverflow)?,
            )
            .ok_or(EngineError::MathOverflow)?,
    };
    let rounded = monthly.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let val = rounded.to_i64().ok_or(EngineError::MathOverflow)?;
    Ok(Paise(val))
}

/// Computes `YYYY-MM-DD` in IST (`+05:30`) for daily SaaS revenue snapshots.
pub fn compute_ist_day_key(now_ms: i64) -> Result<String, EngineError> {
    let dt = ms_to_local_dt(now_ms, IST_OFFSET_SECS)?;
    Ok(format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()))
}
