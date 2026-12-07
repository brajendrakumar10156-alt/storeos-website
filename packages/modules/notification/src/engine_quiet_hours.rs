//! Pure-Rust Offline WASM Timezone & Quiet Hours Deferral Engine (`chrono`, zero floats, zero `chrono-tz`).
//! Supports India (`Asia/Kolkata` +05:30), UAE/SG/JP, US DST (`America/New_York`..`Los_Angeles`),
//! EU/UK DST (`Europe/London`, `Europe/Berlin`, `Europe/Paris`), and `UTC±HH:MM` offsets.

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, Timelike, Weekday};
use storeos_kernel::types::EngineError;

fn nth_weekday_day(year: i32, month: u32, target: Weekday, nth: u32) -> Option<u32> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let first_num = i64::from(first.weekday().num_days_from_sunday());
    let target_num = i64::from(target.num_days_from_sunday());
    let delta = (target_num - first_num).rem_euclid(7) as u32;
    let day = 1 + delta + (nth - 1) * 7;
    NaiveDate::from_ymd_opt(year, month, day).map(|d| d.day())
}

fn last_sunday_day(year: i32, month: u32) -> Option<u32> {
    let next_month_first = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    let last_day = next_month_first.pred_opt()?;
    let back = last_day.weekday().num_days_from_sunday();
    Some(last_day.day().saturating_sub(back))
}

fn is_us_dst_utc(utc_dt: DateTime<chrono::Utc>, std_offset_secs: i32) -> bool {
    let std_offset = match FixedOffset::east_opt(std_offset_secs) {
        Some(o) => o,
        None => return false,
    };
    let local_std = utc_dt.with_timezone(&std_offset);
    let year = local_std.year();
    let (Some(mar_2nd), Some(nov_1st)) = (
        nth_weekday_day(year, 3, Weekday::Sun, 2),
        nth_weekday_day(year, 11, Weekday::Sun, 1),
    ) else {
        return false;
    };
    let key = (local_std.month(), local_std.day(), local_std.hour());
    key >= (3, mar_2nd, 2) && key < (11, nov_1st, 1)
}

fn is_eu_dst_utc(utc_dt: DateTime<chrono::Utc>) -> bool {
    let year = utc_dt.year();
    let (Some(mar_last), Some(oct_last)) = (last_sunday_day(year, 3), last_sunday_day(year, 10)) else {
        return false;
    };
    let key = (utc_dt.month(), utc_dt.day(), utc_dt.hour());
    key >= (3, mar_last, 1) && key < (10, oct_last, 1)
}

fn is_au_sydney_dst_utc(utc_dt: DateTime<chrono::Utc>) -> bool {
    let Some(std_offset) = FixedOffset::east_opt(10 * 3600) else {
        return false;
    };
    let local_std = utc_dt.with_timezone(&std_offset);
    let year = local_std.year();
    let (Some(oct_1st), Some(apr_1st)) = (
        nth_weekday_day(year, 10, Weekday::Sun, 1),
        nth_weekday_day(year, 4, Weekday::Sun, 1),
    ) else {
        return false;
    };
    let key = (local_std.month(), local_std.day(), local_std.hour());
    key >= (10, oct_1st, 2) || key < (4, apr_1st, 2)
}

pub fn parse_timezone_offset_secs(tz: &str, epoch_ms: i64) -> Result<i32, EngineError> {
    let clean = tz.trim();
    let lower = clean.to_ascii_lowercase();
    let utc_dt = DateTime::from_timestamp_millis(epoch_ms).ok_or(EngineError::Validation {
        code: "INVALID_TIMESTAMP",
        message: "Epoch milliseconds out of range".into(),
    })?;

    match lower.as_str() {
        "utc" | "etc/utc" | "gmt" => return Ok(0),
        "asia/kolkata" | "asia/calcutta" | "ist" => return Ok(5 * 3600 + 30 * 60),
        "asia/dubai" | "gst" => return Ok(4 * 3600),
        "asia/singapore" | "asia/kuala_lumpur" | "asia/hong_kong" => return Ok(8 * 3600),
        "asia/tokyo" | "jst" => return Ok(9 * 3600),
        "asia/riyadh" => return Ok(3 * 3600),
        "asia/kathmandu" => return Ok(5 * 3600 + 45 * 60),
        "asia/dhaka" | "asia/almaty" => return Ok(6 * 3600),
        "australia/sydney" => return Ok(if is_au_sydney_dst_utc(utc_dt) { 11 * 3600 } else { 10 * 3600 }),
        "america/new_york" => {
            return Ok(if is_us_dst_utc(utc_dt, -5 * 3600) {
                -4 * 3600
            } else {
                -5 * 3600
            });
        }
        "america/chicago" => {
            return Ok(if is_us_dst_utc(utc_dt, -6 * 3600) {
                -5 * 3600
            } else {
                -6 * 3600
            });
        }
        "america/denver" => {
            return Ok(if is_us_dst_utc(utc_dt, -7 * 3600) {
                -6 * 3600
            } else {
                -7 * 3600
            });
        }
        "america/los_angeles" => {
            return Ok(if is_us_dst_utc(utc_dt, -8 * 3600) {
                -7 * 3600
            } else {
                -8 * 3600
            });
        }
        "europe/london" => return Ok(if is_eu_dst_utc(utc_dt) { 3600 } else { 0 }),
        "europe/berlin" | "europe/paris" | "europe/amsterdam" => {
            return Ok(if is_eu_dst_utc(utc_dt) { 2 * 3600 } else { 3600 });
        }
        _ => {}
    }

    let offset_body = lower
        .strip_prefix("utc")
        .or_else(|| lower.strip_prefix("gmt"))
        .unwrap_or(&lower);
    if let Some((sign, rest)) = offset_body
        .strip_prefix('+')
        .map(|r| (1_i32, r))
        .or_else(|| offset_body.strip_prefix('-').map(|r| (-1_i32, r)))
    {
        let (hh_s, mm_s) = rest.split_once(':').unwrap_or((rest, "0"));
        if !rest.starts_with('+')
            && !rest.starts_with('-')
            && let (Ok(hh), Ok(mm)) = (hh_s.parse::<i32>(), mm_s.parse::<i32>())
            && (0..=14).contains(&hh)
            && (0..=59).contains(&mm)
            && (hh < 14 || mm == 0)
        {
            return Ok(sign * (hh * 3600 + mm * 60));
        }
    }

    Err(EngineError::Validation {
        code: "UNSUPPORTED_TIMEZONE",
        message: format!("Unsupported offline timezone '{clean}'"),
    })
}

/// Returns `Some(next_window_open_ms)` if `apply_quiet_hours` & `quiet_enabled` are true
/// and `now_ms` falls inside `[start_min, end_min)` in `timezone`. OTP/transactional pass `apply_quiet_hours = false`.
pub fn compute_quiet_hours_deferral(
    now_ms: i64,
    timezone: &str,
    quiet_enabled: bool,
    start_min: i64,
    end_min: i64,
    apply_quiet_hours: bool,
) -> Result<Option<i64>, EngineError> {
    if !(0..1440).contains(&start_min) || !(0..1440).contains(&end_min) {
        return Err(EngineError::Validation {
            code: "INVALID_QUIET_HOURS_MINUTE",
            message: "Quiet hours start/end minutes must be in 0..1440".into(),
        });
    }
    let offset_secs = parse_timezone_offset_secs(timezone, now_ms)?;
    if !quiet_enabled || !apply_quiet_hours || start_min == end_min {
        return Ok(None);
    }
    let fixed = FixedOffset::east_opt(offset_secs).ok_or(EngineError::Validation {
        code: "INVALID_TZ_OFFSET",
        message: "Computed timezone offset out of range".into(),
    })?;
    let utc_dt = DateTime::from_timestamp_millis(now_ms).ok_or(EngineError::Validation {
        code: "INVALID_TIMESTAMP",
        message: "Epoch timestamp out of range".into(),
    })?;
    let local = utc_dt.with_timezone(&fixed);
    let cur_min = i64::from(local.hour()) * 60 + i64::from(local.minute());

    let in_quiet = if start_min > end_min {
        cur_min >= start_min || cur_min < end_min
    } else {
        cur_min >= start_min && cur_min < end_min
    };
    if !in_quiet {
        return Ok(None);
    }

    let mut target_date = local.date_naive();
    if start_min > end_min && cur_min >= start_min {
        target_date = target_date
            .succ_opt()
            .ok_or_else(|| EngineError::Permanent("Date overflow in quiet hours".into()))?;
    }
    let open_h = u32::try_from(end_min / 60).map_err(|_| EngineError::Validation {
        code: "INVALID_QUIET_HOURS_MINUTE",
        message: "Invalid quiet hours end hour".into(),
    })?;
    let open_m = u32::try_from(end_min % 60).map_err(|_| EngineError::Validation {
        code: "INVALID_QUIET_HOURS_MINUTE",
        message: "Invalid quiet hours end minute".into(),
    })?;
    let open_time = NaiveTime::from_hms_opt(open_h, open_m, 0)
        .ok_or_else(|| EngineError::Permanent("Invalid quiet end minute".into()))?;
    let target_naive = target_date.and_time(open_time);
    let approx_ms = (target_naive - Duration::seconds(i64::from(offset_secs))).and_utc().timestamp_millis();
    let mut target_offset = parse_timezone_offset_secs(timezone, approx_ms)?;
    let mut target_ms = (target_naive - Duration::seconds(i64::from(target_offset))).and_utc().timestamp_millis();
    let refined_offset = parse_timezone_offset_secs(timezone, target_ms)?;
    if refined_offset != target_offset {
        target_offset = refined_offset;
        target_ms = (target_naive - Duration::seconds(i64::from(target_offset))).and_utc().timestamp_millis();
    }
    Ok(Some(target_ms))
}
