//! Shared zero-float calendar recurrence, proration math, dunning backoff,
//! RBI pre-debit window & India FY helpers (`storeos-mod-common`).
//!
//! Designed for reuse across both commerce subscriptions (`storeos-subscription`)
//! and future SaaS merchant billing without duplicate calendar or financial logic.

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, NaiveTime, TimeZone};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{EngineError, Paise};

pub const IST_OFFSET_SECS: i32 = 19_800;
pub const DAY_MS: i64 = 86_400_000;
pub const HOUR_MS: i64 = 3_600_000;

/// Recurring billing cadence covering both fixed intervals (`Day`/`Week`) and
/// calendar-anchored periods (`Month`/`Quarter`/`Year`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BillingInterval {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl BillingInterval {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Day => "DAY",
            Self::Week => "WEEK",
            Self::Month => "MONTH",
            Self::Quarter => "QUARTER",
            Self::Year => "YEAR",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "DAY" | "DAILY" => Ok(Self::Day),
            "WEEK" | "WEEKLY" => Ok(Self::Week),
            "MONTH" | "MONTHLY" => Ok(Self::Month),
            "QUARTER" | "QUARTERLY" => Ok(Self::Quarter),
            "YEAR" | "YEARLY" | "ANNUAL" => Ok(Self::Year),
            other => Err(EngineError::Validation {
                code: "INVALID_BILLING_INTERVAL",
                message: format!("Unknown billing_interval '{other}'"),
            }),
        }
    }

    pub const fn is_calendar_anchored(self) -> bool {
        matches!(self, Self::Month | Self::Quarter | Self::Year)
    }
}

/// Strategy choosing the persistent anchor day of month (`1..=31`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AnchorDayPolicy {
    #[default]
    SubscriptionStart,
    MonthStartFirst,
    CustomDay,
}

impl AnchorDayPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SubscriptionStart => "SUBSCRIPTION_START",
            Self::MonthStartFirst => "MONTH_START_1ST",
            Self::CustomDay => "CUSTOM_DAY",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "SUBSCRIPTION_START" => Ok(Self::SubscriptionStart),
            "MONTH_START_1ST" => Ok(Self::MonthStartFirst),
            "CUSTOM_DAY" => Ok(Self::CustomDay),
            other => Err(EngineError::Validation {
                code: "INVALID_ANCHOR_DAY_POLICY",
                message: format!("Unknown anchor_day_policy '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProrationBreakdown {
    pub total_period_ms: i64,
    pub elapsed_ms: i64,
    pub remaining_ms: i64,
    pub unused_old_credit_minor: Paise,
    pub remaining_new_cost_minor: Paise,
    pub net_delta_minor: i64,
    pub credit_carry_forward_minor: Paise,
}

pub const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub const fn days_in_civil_month(year: i32, month: u32) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

pub fn validate_tz_offset(tz_offset_secs: i32) -> Result<FixedOffset, EngineError> {
    if !(-43_200..=50_400).contains(&tz_offset_secs) {
        return Err(EngineError::Validation {
            code: "INVALID_TIMEZONE_OFFSET",
            message: format!("Timezone offset '{tz_offset_secs}' out of UTC-12..UTC+14 bounds"),
        });
    }
    FixedOffset::east_opt(tz_offset_secs).ok_or_else(|| EngineError::Validation {
        code: "INVALID_TIMEZONE_OFFSET",
        message: "Failed to construct timezone FixedOffset".to_string(),
    })
}

pub fn ms_to_local_dt(ts_ms: i64, tz_offset_secs: i32) -> Result<DateTime<FixedOffset>, EngineError> {
    let tz = validate_tz_offset(tz_offset_secs)?;
    DateTime::from_timestamp_millis(ts_ms)
        .map(|utc| utc.with_timezone(&tz))
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_TIMESTAMP",
            message: format!("Timestamp '{ts_ms}' cannot map to calendar datetime"),
        })
}

fn local_date_time_to_ms(
    tz: FixedOffset,
    date: NaiveDate,
    time: NaiveTime,
) -> Result<i64, EngineError> {
    let naive = date.and_time(time);
    tz.from_local_datetime(&naive)
        .single()
        .map(|dt| dt.timestamp_millis())
        .ok_or(EngineError::MathOverflow)
}

fn add_months_clamped(year: i32, month: u32, months_to_add: i32, anchor_day: u8) -> Option<NaiveDate> {
    let base_idx = year.checked_mul(12)?.checked_add(i32::try_from(month).ok()? - 1)?;
    let target_idx = base_idx.checked_add(months_to_add)?;
    let target_year = target_idx.div_euclid(12);
    let target_month = u32::try_from(target_idx.rem_euclid(12) + 1).ok()?;
    let max_day = days_in_civil_month(target_year, target_month);
    let clamped_day = u32::from(anchor_day.clamp(1, max_day));
    NaiveDate::from_ymd_opt(target_year, target_month, clamped_day)
}

/// Computes `(anchor_day, period_start_ms, period_end_ms)` when a subscription begins.
pub fn resolve_initial_billing_cycle(
    policy: AnchorDayPolicy,
    custom_anchor_day: Option<u8>,
    start_ms: i64,
    tz_offset_secs: i32,
    interval: BillingInterval,
    interval_count: u32,
    follow_calendar_months: bool,
) -> Result<(u8, i64, i64), EngineError> {
    if interval_count == 0 || interval_count > 366 {
        return Err(EngineError::Validation {
            code: "INVALID_INTERVAL_COUNT",
            message: "interval_count must be between 1 and 366".to_string(),
        });
    }
    let tz = validate_tz_offset(tz_offset_secs)?;
    let start_dt = ms_to_local_dt(start_ms, tz_offset_secs)?;

    let eff_policy = if follow_calendar_months && interval.is_calendar_anchored() {
        AnchorDayPolicy::MonthStartFirst
    } else {
        policy
    };

    let anchor_day = match eff_policy {
        AnchorDayPolicy::SubscriptionStart => u8::try_from(start_dt.day()).unwrap_or(1),
        AnchorDayPolicy::MonthStartFirst => 1,
        AnchorDayPolicy::CustomDay => {
            let d = custom_anchor_day.ok_or_else(|| EngineError::Validation {
                code: "MISSING_CUSTOM_ANCHOR_DAY",
                message: "custom_anchor_day is required for CUSTOM_DAY policy".to_string(),
            })?;
            if !(1..=31).contains(&d) {
                return Err(EngineError::Validation {
                    code: "INVALID_CUSTOM_ANCHOR_DAY",
                    message: "custom_anchor_day must be 1..=31".to_string(),
                });
            }
            d
        }
    };

    let period_end_ms = if follow_calendar_months && interval.is_calendar_anchored() {
        let months = match interval {
            BillingInterval::Month => i32::try_from(interval_count).map_err(|_| EngineError::MathOverflow)?,
            BillingInterval::Quarter => {
                i32::try_from(interval_count).map_err(|_| EngineError::MathOverflow)? * 3
            }
            BillingInterval::Year => {
                i32::try_from(interval_count).map_err(|_| EngineError::MathOverflow)? * 12
            }
            BillingInterval::Day | BillingInterval::Week => 0,
        };
        let end_date = add_months_clamped(start_dt.year(), start_dt.month(), months, 1)
            .ok_or(EngineError::MathOverflow)?;
        let midnight = NaiveTime::from_hms_opt(0, 0, 0).ok_or(EngineError::MathOverflow)?;
        local_date_time_to_ms(tz, end_date, midnight)?
    } else {
        let (_, end_ms) = advance_billing_period(
            anchor_day,
            start_ms,
            tz_offset_secs,
            interval,
            interval_count,
            follow_calendar_months,
        )?;
        end_ms
    };

    Ok((anchor_day, start_ms, period_end_ms))
}

/// Advances one period preserving the original `anchor_day` across short months & leap years.
pub fn advance_billing_period(
    anchor_day: u8,
    current_start_ms: i64,
    tz_offset_secs: i32,
    interval: BillingInterval,
    interval_count: u32,
    follow_calendar_months: bool,
) -> Result<(i64, i64), EngineError> {
    if interval_count == 0 || interval_count > 366 {
        return Err(EngineError::Validation {
            code: "INVALID_INTERVAL_COUNT",
            message: "interval_count must be between 1 and 366".to_string(),
        });
    }
    let tz = validate_tz_offset(tz_offset_secs)?;
    let start_dt = ms_to_local_dt(current_start_ms, tz_offset_secs)?;
    let eff_anchor = if follow_calendar_months && interval.is_calendar_anchored() {
        1
    } else {
        anchor_day.clamp(1, 31)
    };
    let end_ms = match interval {
        BillingInterval::Day => {
            let days = u64::from(interval_count);
            let next_date = start_dt
                .date_naive()
                .checked_add_days(Days::new(days))
                .ok_or(EngineError::MathOverflow)?;
            local_date_time_to_ms(tz, next_date, start_dt.time())?
        }
        BillingInterval::Week => {
            let days = u64::from(interval_count) * 7;
            let next_date = start_dt
                .date_naive()
                .checked_add_days(Days::new(days))
                .ok_or(EngineError::MathOverflow)?;
            local_date_time_to_ms(tz, next_date, start_dt.time())?
        }
        BillingInterval::Month | BillingInterval::Quarter | BillingInterval::Year => {
            let mul = match interval {
                BillingInterval::Month => 1_i32,
                BillingInterval::Quarter => 3_i32,
                BillingInterval::Year => 12_i32,
                BillingInterval::Day | BillingInterval::Week => 0,
            };
            let months = i32::try_from(interval_count)
                .map_err(|_| EngineError::MathOverflow)?
                .checked_mul(mul)
                .ok_or(EngineError::MathOverflow)?;
            let next_date =
                add_months_clamped(start_dt.year(), start_dt.month(), months, eff_anchor)
                    .ok_or(EngineError::MathOverflow)?;
            local_date_time_to_ms(tz, next_date, start_dt.time())?
        }
    };
    Ok((current_start_ms, end_ms))
}

fn round_decimal_half_up_i64(val: Decimal) -> Result<i64, EngineError> {
    let rounded = val.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let as_i64 = i64::try_from(rounded.mantissa()).map_err(|_| EngineError::MathOverflow)?;
    let _ = Paise(as_i64).validate_d1_safe()?;
    Ok(as_i64)
}

/// Computes zero-float exact half-up proration delta between two plans within a period.
pub fn compute_proration_delta(
    old_period_minor: Paise,
    new_period_minor: Paise,
    period_start_ms: i64,
    switch_at_ms: i64,
    period_end_ms: i64,
) -> Result<ProrationBreakdown, EngineError> {
    old_period_minor.validate_d1_safe()?;
    new_period_minor.validate_d1_safe()?;
    if period_end_ms <= period_start_ms {
        return Err(EngineError::Validation {
            code: "INVALID_BILLING_WINDOW",
            message: "period_end_ms must exceed period_start_ms".to_string(),
        });
    }
    if switch_at_ms < period_start_ms || switch_at_ms > period_end_ms {
        return Err(EngineError::Validation {
            code: "SWITCH_OUTSIDE_PERIOD",
            message: "switch_at_ms must lie within [period_start_ms, period_end_ms]".to_string(),
        });
    }
    let total_period_ms = period_end_ms.checked_sub(period_start_ms).ok_or(EngineError::MathOverflow)?;
    let elapsed_ms = switch_at_ms.checked_sub(period_start_ms).ok_or(EngineError::MathOverflow)?;
    let remaining_ms = period_end_ms.checked_sub(switch_at_ms).ok_or(EngineError::MathOverflow)?;

    let denom = Decimal::from(total_period_ms);
    let rem_dec = Decimal::from(remaining_ms);
    let unused_num = Decimal::from(old_period_minor.0)
        .checked_mul(rem_dec)
        .ok_or(EngineError::MathOverflow)?;
    let unused_raw = round_decimal_half_up_i64(
        unused_num.checked_div(denom).ok_or(EngineError::MathOverflow)?,
    )?
    .clamp(0, old_period_minor.0);

    let new_num = Decimal::from(new_period_minor.0)
        .checked_mul(rem_dec)
        .ok_or(EngineError::MathOverflow)?;
    let new_raw = round_decimal_half_up_i64(
        new_num.checked_div(denom).ok_or(EngineError::MathOverflow)?,
    )?
    .clamp(0, new_period_minor.0);

    let net_delta_minor = new_raw.checked_sub(unused_raw).ok_or(EngineError::MathOverflow)?;
    let credit_carry_forward_minor = if net_delta_minor < 0 {
        Paise(net_delta_minor.checked_neg().ok_or(EngineError::MathOverflow)?)
    } else {
        Paise::ZERO
    };

    Ok(ProrationBreakdown {
        total_period_ms,
        elapsed_ms,
        remaining_ms,
        unused_old_credit_minor: Paise(unused_raw),
        remaining_new_cost_minor: Paise(new_raw),
        net_delta_minor,
        credit_carry_forward_minor,
    })
}

/// Exponential renewal retry schedule (`1d -> 2d -> 4d -> 7d` cap).
pub fn compute_dunning_backoff_ms(attempt_no: u32) -> i64 {
    let shift = attempt_no.saturating_sub(1).min(4);
    let days = (1_i64 << shift).min(7);
    days * DAY_MS
}

/// Computes RBI e-Mandate pre-debit notice deadline (`due_at_ms - lead_hours`).
pub fn compute_rbi_pre_debit_at_ms(due_at_ms: i64, lead_hours: i64) -> Result<i64, EngineError> {
    if !(0..=168).contains(&lead_hours) {
        return Err(EngineError::Validation {
            code: "INVALID_PRE_DEBIT_LEAD",
            message: "pre_debit_lead_hours must be within 0..=168".to_string(),
        });
    }
    let delta = lead_hours.checked_mul(HOUR_MS).ok_or(EngineError::MathOverflow)?;
    due_at_ms.checked_sub(delta).ok_or(EngineError::MathOverflow)
}

/// Computes India fiscal year short label (`"25-26"`, `"26-27"`) in merchant timezone.
pub fn compute_india_fy_label(ts_ms: i64, tz_offset_secs: i32) -> Result<String, EngineError> {
    let dt = ms_to_local_dt(ts_ms, tz_offset_secs)?;
    let start_year = if dt.month() >= 4 {
        dt.year()
    } else {
        dt.year() - 1
    };
    let a = start_year.rem_euclid(100);
    let b = (start_year + 1).rem_euclid(100);
    Ok(format!("{a:02}-{b:02}"))
}
