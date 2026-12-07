//! Quota period window resolution (`YYYY-MM` in merchant TZ / `RPM-*` / `TOTAL`),
//! unlimited `-1` handling, entitlement override stacking & integer overage block pricing.

use crate::models::{PlatformPlanDto, ResourceOverageRateSpec, TenantEntitlementOverridesDto};
use chrono::{Datelike, NaiveDate, TimeZone, Utc};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};
use storeos_mod_common::billing_math::{ms_to_local_dt, validate_tz_offset};

pub fn is_structural_resource(resource_key: &str) -> bool {
    matches!(
        resource_key.trim(),
        "max_staff"
            | "max_products"
            | "max_locations"
            | "max_custom_domains"
            | "max_webhooks"
            | "b2_storage_quota_bytes"
            | "max_single_video_bytes"
            | "d1_storage_quota_bytes"
    )
}

pub fn resolve_period_window(
    resource_key: &str,
    now_ms: i64,
    tz_offset_secs: i32,
) -> Result<(String, i64), EngineError> {
    validate_tz_offset(tz_offset_secs)?;
    let key = resource_key.trim();
    if key.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_RESOURCE_KEY",
            message: "resource_key cannot be empty".to_string(),
        });
    }
    if is_structural_resource(key) {
        return Ok(("TOTAL".to_string(), 0));
    }
    if key == "api_rpm" || key.ends_with("_rpm") {
        let bucket = now_ms.div_euclid(60_000);
        let reset_at_ms = bucket
            .checked_add(1)
            .and_then(|b| b.checked_mul(60_000))
            .ok_or(EngineError::MathOverflow)?;
        return Ok((format!("RPM-{bucket}"), reset_at_ms));
    }
    if key.contains("monthly") {
        let dt = ms_to_local_dt(now_ms, tz_offset_secs)?;
        let year = dt.year();
        let month = dt.month();
        let (next_year, next_month) = if month == 12 {
            (year.checked_add(1).ok_or(EngineError::MathOverflow)?, 1_u32)
        } else {
            (year, month + 1)
        };
        let next_naive = NaiveDate::from_ymd_opt(next_year, next_month, 1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .ok_or(EngineError::MathOverflow)?;
        let next_local_ms = Utc
            .from_utc_datetime(&next_naive)
            .timestamp_millis()
            .checked_sub(i64::from(tz_offset_secs) * 1_000)
            .ok_or(EngineError::MathOverflow)?;
        return Ok((format!("{year:04}-{month:02}"), next_local_ms));
    }
    Ok(("TOTAL".to_string(), 0))
}

/// Resolves effective plan + override limit for `resource_key`. `-1` always remains `-1` (unlimited).
pub fn resolve_effective_quota_limit(
    plan: &PlatformPlanDto,
    overrides: Option<&TenantEntitlementOverridesDto>,
    resource_key: &str,
) -> i64 {
    let key = resource_key.trim();
    let (base, extra) = match key {
        "max_staff" => (plan.max_staff, overrides.map_or(0, |o| o.extra_staff)),
        "max_products" => (plan.max_products, overrides.map_or(0, |o| o.extra_products)),
        "max_locations" => (plan.max_locations, overrides.map_or(0, |o| o.extra_locations)),
        "max_custom_domains" => (
            plan.max_custom_domains,
            overrides.map_or(0, |o| o.extra_custom_domains),
        ),
        "max_webhooks" => (plan.max_webhooks, overrides.map_or(0, |o| o.extra_webhooks)),
        "b2_storage_quota_bytes" => (
            plan.b2_storage_quota_bytes,
            overrides.map_or(0, |o| o.extra_b2_bytes),
        ),
        "max_single_video_bytes" => (plan.max_single_video_bytes, 0),
        "d1_storage_quota_bytes" => (plan.d1_storage_quota_bytes, 0),
        "d1_monthly_writes" => (
            plan.d1_monthly_writes_limit,
            overrides.map_or(0, |o| o.extra_d1_writes),
        ),
        "ai_monthly_builds" => (
            plan.ai_monthly_builds_limit,
            overrides.map_or(0, |o| o.extra_ai_builds),
        ),
        "ai_monthly_tokens" => (
            plan.ai_monthly_tokens_limit,
            overrides.map_or(0, |o| o.extra_ai_tokens),
        ),
        "api_rpm" => (plan.api_rpm_limit, 0),
        "api_monthly_requests" => (plan.api_monthly_requests_limit, 0),
        "emails_monthly" => (plan.emails_monthly_limit, 0),
        custom => {
            let plan_val = plan.custom_quotas.get(custom).copied().unwrap_or(-1);
            let ov_val = overrides.and_then(|o| o.custom_quotas.get(custom).copied());
            return match ov_val {
                Some(-1) => -1,
                Some(v) => v.max(0),
                None => plan_val,
            };
        }
    };
    if base < 0 {
        return -1;
    }
    base.saturating_add(extra).max(0)
}

pub fn resolve_effective_feature_flag(
    plan: &PlatformPlanDto,
    overrides: Option<&TenantEntitlementOverridesDto>,
    feature_key: &str,
) -> bool {
    let key = feature_key.trim();
    if let Some(ov) = overrides.and_then(|o| o.feature_overrides.get(key)) {
        return *ov;
    }
    plan.feature_flags.get(key).copied().unwrap_or(false)
}

/// Computes integer ceiling-block overage charge for `excess_units` in `currency`.
pub fn compute_overage_charge_minor(
    spec: &ResourceOverageRateSpec,
    currency: CurrencyCode,
    excess_units: i64,
) -> Result<Paise, EngineError> {
    if excess_units <= 0 {
        return Ok(Paise::ZERO);
    }
    if spec.block_units <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_OVERAGE_BLOCK_UNITS",
            message: "overage rate block_units must be > 0".to_string(),
        });
    }
    let unit_rate = spec
        .per_currency_minor
        .get(currency.as_str())
        .copied()
        .unwrap_or(spec.default_minor_per_block);
    if unit_rate < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_OVERAGE_RATE",
            message: "overage unit rate cannot be negative".to_string(),
        });
    }
    let blocks = i128::from(excess_units)
        .checked_add(i128::from(spec.block_units) - 1)
        .and_then(|n| n.checked_div(i128::from(spec.block_units)))
        .ok_or(EngineError::MathOverflow)?;
    let charge = blocks
        .checked_mul(i128::from(unit_rate))
        .ok_or(EngineError::MathOverflow)?;
    let charge_i64 = i64::try_from(charge).map_err(|_| EngineError::MathOverflow)?;
    Ok(Paise(charge_i64))
}
