//! Pure IST (`+05:30`) dispatch cutoff, half-day override, weekly-off bitmask,
//! and promised EDD window computation (`MAX_HOLIDAY_LOOKAHEAD_DAYS = 30`).

use crate::validators::validate_dispatch_cutoff_ist;
use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, TimeZone, Timelike, Weekday};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use storeos_kernel::types::EngineError;

pub const IST_OFFSET_SECS: i32 = 19_800;
pub const MAX_HOLIDAY_LOOKAHEAD_DAYS: u32 = 30;
pub const DEFAULT_HALF_DAY_CUTOFF_HOUR_IST: u8 = 13;

pub const WEEKLY_OFF_MON: u8 = 1 << 0;
pub const WEEKLY_OFF_TUE: u8 = 1 << 1;
pub const WEEKLY_OFF_WED: u8 = 1 << 2;
pub const WEEKLY_OFF_THU: u8 = 1 << 3;
pub const WEEKLY_OFF_FRI: u8 = 1 << 4;
pub const WEEKLY_OFF_SAT: u8 = 1 << 5;
pub const WEEKLY_OFF_SUN: u8 = 1 << 6;
pub const WEEKLY_OFF_ALL: u8 = 0b0111_1111;

pub const fn weekly_off_bit(weekday: Weekday) -> u8 {
    1_u8 << weekday.num_days_from_monday()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromisedSlaWindow {
    pub dispatch_day_yyyymmdd: i32,
    pub promised_min_ms: i64,
    pub promised_max_ms: i64,
    pub shifted_by_cutoff_or_holiday: bool,
    pub effective_cutoff_hour_ist: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationHolidayRule {
    pub holiday_date_yyyymmdd: i32,
    pub is_half_day: bool,
    pub is_weekly_off: bool,
}

pub fn compute_promised_edd_window(
    placed_ms: i64,
    cutoff_hour_ist: u8,
    holidays: &[LocationHolidayRule],
    weekly_off_mask: u8,
    min_transit_days: u16,
    max_transit_days: u16,
) -> Result<PromisedSlaWindow, EngineError> {
    compute_promised_edd_window_with_half_day(
        placed_ms,
        cutoff_hour_ist,
        DEFAULT_HALF_DAY_CUTOFF_HOUR_IST,
        holidays,
        weekly_off_mask,
        min_transit_days,
        max_transit_days,
    )
}

pub fn compute_promised_edd_window_with_half_day(
    placed_ms: i64,
    cutoff_hour_ist: u8,
    half_day_cutoff_hour_ist: u8,
    holidays: &[LocationHolidayRule],
    weekly_off_mask: u8,
    min_transit_days: u16,
    max_transit_days: u16,
) -> Result<PromisedSlaWindow, EngineError> {
    let cutoff = validate_dispatch_cutoff_ist(cutoff_hour_ist)?;
    let half_cutoff = validate_dispatch_cutoff_ist(half_day_cutoff_hour_ist)?;
    if min_transit_days > max_transit_days || max_transit_days > 90 {
        return Err(EngineError::Validation {
            code: "INVALID_ETA_DAYS",
            message: "Transit days must satisfy min <= max <= 90".to_string(),
        });
    }
    let ist = ist_offset()?;
    let placed_ist = DateTime::from_timestamp_millis(placed_ms)
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_TIMESTAMP",
            message: "placed_ms out of timestamp range".to_string(),
        })?
        .with_timezone(&ist);
    let placed_date = placed_ist.date_naive();
    if !(1970..=2100).contains(&placed_date.year()) {
        return Err(EngineError::Validation {
            code: "INVALID_TIMESTAMP",
            message: "placed_ms IST year must be within 1970..=2100".to_string(),
        });
    }
    let placed_hour = u8::try_from(placed_ist.hour()).map_err(|_| EngineError::MathOverflow)?;

    let mut rule_map: HashMap<i32, LocationHolidayRule> = HashMap::with_capacity(holidays.len());
    for h in holidays {
        let _ = yyyymmdd_to_naive_date(h.holiday_date_yyyymmdd)?;
        rule_map.insert(h.holiday_date_yyyymmdd, *h);
    }

    let day0_ymd = naive_date_to_yyyymmdd(placed_date)?;
    let day0_rule = rule_map.get(&day0_ymd);
    let day0_weekly_off = (weekly_off_mask & weekly_off_bit(placed_date.weekday())) != 0
        || day0_rule.is_some_and(|r| r.is_weekly_off);
    let day0_full_holiday = day0_rule.is_some_and(|r| !r.is_half_day && !r.is_weekly_off);
    let day0_half_day = day0_rule.is_some_and(|r| r.is_half_day && !r.is_weekly_off);
    let effective_cutoff = if day0_half_day {
        cutoff.min(half_cutoff)
    } else {
        cutoff
    };

    let mut dispatch_date: Option<NaiveDate> = None;
    let mut shifted = false;
    if !day0_weekly_off && !day0_full_holiday && placed_hour < effective_cutoff {
        dispatch_date = Some(placed_date);
    } else {
        shifted = true;
        for offset in 1..=MAX_HOLIDAY_LOOKAHEAD_DAYS {
            let candidate = placed_date
                .checked_add_days(Days::new(u64::from(offset)))
                .ok_or(EngineError::MathOverflow)?;
            let ymd = naive_date_to_yyyymmdd(candidate)?;
            let rule = rule_map.get(&ymd);
            let is_weekly_off = (weekly_off_mask & weekly_off_bit(candidate.weekday())) != 0
                || rule.is_some_and(|r| r.is_weekly_off);
            let is_full_holiday = rule.is_some_and(|r| !r.is_half_day && !r.is_weekly_off);
            if !is_weekly_off && !is_full_holiday {
                dispatch_date = Some(candidate);
                break;
            }
        }
    }

    let dispatch = dispatch_date.ok_or_else(|| EngineError::Validation {
        code: "NO_WORKING_DISPATCH_DAY",
        message: format!("No working dispatch day found within {MAX_HOLIDAY_LOOKAHEAD_DAYS} days"),
    })?;
    let dispatch_day_yyyymmdd = naive_date_to_yyyymmdd(dispatch)?;
    let min_date = dispatch
        .checked_add_days(Days::new(u64::from(min_transit_days)))
        .ok_or(EngineError::MathOverflow)?;
    let max_date = dispatch
        .checked_add_days(Days::new(u64::from(max_transit_days)))
        .ok_or(EngineError::MathOverflow)?;

    let promised_min_ms = ist_hms_ms(&ist, min_date, 0, 0, 0, 0)?.max(placed_ms);
    let promised_max_ms = ist_hms_ms(&ist, max_date, 23, 59, 59, 999)?;
    Ok(PromisedSlaWindow {
        dispatch_day_yyyymmdd,
        promised_min_ms,
        promised_max_ms,
        shifted_by_cutoff_or_holiday: shifted,
        effective_cutoff_hour_ist: effective_cutoff,
    })
}

pub fn ist_offset() -> Result<FixedOffset, EngineError> {
    FixedOffset::east_opt(IST_OFFSET_SECS)
        .ok_or_else(|| EngineError::Permanent("Invalid IST +05:30 FixedOffset".to_string()))
}

fn ist_hms_ms(
    ist: &FixedOffset,
    date: NaiveDate,
    hh: u32,
    mm: u32,
    ss: u32,
    ms: u32,
) -> Result<i64, EngineError> {
    let naive = date
        .and_hms_milli_opt(hh, mm, ss, ms)
        .ok_or_else(|| EngineError::Permanent("Invalid IST wall clock time".to_string()))?;
    ist.from_local_datetime(&naive)
        .single()
        .map(|dt| dt.timestamp_millis())
        .ok_or_else(|| EngineError::Permanent("Ambiguous IST local datetime".to_string()))
}

pub fn naive_date_to_yyyymmdd(date: NaiveDate) -> Result<i32, EngineError> {
    let y = date.year();
    let m = i32::try_from(date.month()).map_err(|_| EngineError::MathOverflow)?;
    let d = i32::try_from(date.day()).map_err(|_| EngineError::MathOverflow)?;
    Ok(y * 10_000 + m * 100 + d)
}

pub fn yyyymmdd_to_naive_date(yyyymmdd: i32) -> Result<NaiveDate, EngineError> {
    let y = yyyymmdd / 10_000;
    let rem = yyyymmdd % 10_000;
    let m = u32::try_from(rem / 100).map_err(|_| EngineError::Validation {
        code: "INVALID_HOLIDAY_DATE",
        message: format!("Invalid holiday date '{yyyymmdd}'"),
    })?;
    let d = u32::try_from(rem % 100).map_err(|_| EngineError::Validation {
        code: "INVALID_HOLIDAY_DATE",
        message: format!("Invalid holiday date '{yyyymmdd}'"),
    })?;
    if !(1970..=2100).contains(&y) {
        return Err(EngineError::Validation {
            code: "INVALID_HOLIDAY_DATE",
            message: format!("Holiday year out of 1970..=2100 in '{yyyymmdd}'"),
        });
    }
    NaiveDate::from_ymd_opt(y, m, d).ok_or_else(|| EngineError::Validation {
        code: "INVALID_HOLIDAY_DATE",
        message: format!("Non-existent calendar date '{yyyymmdd}'"),
    })
}
