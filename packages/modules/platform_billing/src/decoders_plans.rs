//! Fail-closed row decoders for `platform_global_controls`, `platform_plans`, and `platform_plan_coupons`.

use crate::models::{
    PlatformCouponDiscountKind, PlatformFeeMode, PlatformGlobalControlsDto, PlatformPlanCouponDto,
    PlatformPlanDto,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise,
    row_str, row_typed_id, AnchorDayPolicy, BillingInterval,
};

pub(crate) fn row_u32(row: &Map<String, Value>, key: &str) -> Result<u32, EngineError> {
    let v = row_i64(row, key)?;
    u32::try_from(v).map_err(|_| EngineError::Permanent(format!("Negative u32 in '{key}'")))
}

pub(crate) fn row_opt_u32(row: &Map<String, Value>, key: &str) -> Result<Option<u32>, EngineError> {
    match row_opt_i64(row, key) {
        Some(v) => u32::try_from(v)
            .map(Some)
            .map_err(|_| EngineError::Permanent(format!("Negative u32 in '{key}'"))),
        None => Ok(None),
    }
}

pub(crate) fn row_u8(row: &Map<String, Value>, key: &str) -> Result<u8, EngineError> {
    let v = row_i64(row, key)?;
    u8::try_from(v).map_err(|_| EngineError::Permanent(format!("Out-of-range u8 in '{key}'")))
}

pub(crate) fn row_opt_u8(row: &Map<String, Value>, key: &str) -> Result<Option<u8>, EngineError> {
    match row_opt_i64(row, key) {
        Some(v) => u8::try_from(v)
            .map(Some)
            .map_err(|_| EngineError::Permanent(format!("Out-of-range u8 in '{key}'"))),
        None => Ok(None),
    }
}

pub(crate) fn row_i32(row: &Map<String, Value>, key: &str) -> Result<i32, EngineError> {
    let v = row_i64(row, key)?;
    i32::try_from(v).map_err(|_| EngineError::Permanent(format!("Out-of-range i32 in '{key}'")))
}

pub(crate) fn row_opt_bool(row: &Map<String, Value>, key: &str) -> Option<bool> {
    row_opt_i64(row, key).map(|v| v != 0)
}

pub(crate) fn row_opt_paise(
    row: &Map<String, Value>,
    key: &str,
) -> Result<Option<Paise>, EngineError> {
    match row_opt_i64(row, key) {
        Some(v) => {
            if v < 0 {
                return Err(EngineError::Permanent(format!("Negative Paise in '{key}'")));
            }
            Ok(Some(Paise(v)))
        }
        None => Ok(None),
    }
}

pub(crate) fn row_json_typed<T: DeserializeOwned>(
    row: &Map<String, Value>,
    key: &str,
) -> Result<T, EngineError> {
    let raw = row_str(row, key)?;
    serde_json::from_str(&raw)
        .map_err(|e| EngineError::Permanent(format!("Corrupt JSON in '{key}': {e}")))
}

pub fn decode_global_controls_row(
    row: &Map<String, Value>,
) -> Result<PlatformGlobalControlsDto, EngineError> {
    Ok(PlatformGlobalControlsDto {
        self_signup_enabled: row_bool(row, "self_signup_enabled")?,
        turnstile_required_on_signup: row_bool(row, "turnstile_required_on_signup")?,
        allow_new_free_trials: row_bool(row, "allow_new_free_trials")?,
        allow_ai_generation: row_bool(row, "allow_ai_generation")?,
        allow_custom_domains: row_bool(row, "allow_custom_domains")?,
        maintenance_mode: row_bool(row, "maintenance_mode")?,
        usd_inr_effective_rate_bps: row_u32(row, "usd_inr_effective_rate_bps")?,
        seller_legal_name: row_str(row, "seller_legal_name")?,
        seller_gstin: row_opt_str(row, "seller_gstin"),
        seller_state_code: row_str(row, "seller_state_code")?,
        seller_lut_number: row_opt_str(row, "seller_lut_number"),
        seller_lut_valid_from_ms: row_opt_i64(row, "seller_lut_valid_from_ms"),
        seller_lut_valid_until_ms: row_opt_i64(row, "seller_lut_valid_until_ms"),
        default_sac_code: row_str(row, "default_sac_code")?,
        default_gst_rate_bps: row_u32(row, "default_gst_rate_bps")?,
        default_grace_period_days: row_u32(row, "default_grace_period_days")?,
        default_dunning_max_attempts: row_u32(row, "default_dunning_max_attempts")?,
        default_require_rbi_pre_debit: row_bool(row, "default_require_rbi_pre_debit")?,
        default_pre_debit_lead_hours: row_i64(row, "default_pre_debit_lead_hours")?,
        default_auto_debit_afa_limit_minor: row_paise(row, "default_auto_debit_afa_limit_minor")?,
        default_tds_section: row_str(row, "default_tds_section")?,
        default_tds_fy_threshold_minor: row_paise(row, "default_tds_fy_threshold_minor")?,
        default_tds_rate_bps: row_u32(row, "default_tds_rate_bps")?,
        default_no_pan_tds_rate_bps: row_u32(row, "default_no_pan_tds_rate_bps")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_plan_row(row: &Map<String, Value>) -> Result<PlatformPlanDto, EngineError> {
    Ok(PlatformPlanDto {
        id: row_typed_id(row, "id")?,
        plan_key: row_str(row, "plan_key")?,
        plan_version: row_i64(row, "plan_version")?,
        display_name: row_str(row, "display_name")?,
        description: row_opt_str(row, "description"),
        sort_order: row_i64(row, "sort_order")?,
        is_active: row_bool(row, "is_active")?,
        is_public: row_bool(row, "is_public")?,
        is_legacy_only: row_bool(row, "is_legacy_only")?,
        billing_interval: BillingInterval::parse(&row_str(row, "billing_interval")?)?,
        interval_count: row_u32(row, "interval_count")?,
        follow_calendar_months: row_bool(row, "follow_calendar_months")?,
        anchor_day_policy: AnchorDayPolicy::parse(&row_str(row, "anchor_day_policy")?)?,
        custom_anchor_day: row_opt_u8(row, "custom_anchor_day")?,
        trial_days: row_u32(row, "trial_days")?,
        trial_requires_mandate: row_bool(row, "trial_requires_mandate")?,
        intro_price_minor: row_opt_paise(row, "intro_price_minor")?,
        intro_cycles: row_u32(row, "intro_cycles")?,
        grace_period_days: row_opt_u32(row, "grace_period_days")?,
        max_dunning_attempts: row_opt_u32(row, "max_dunning_attempts")?,
        require_rbi_pre_debit: row_opt_bool(row, "require_rbi_pre_debit"),
        pre_debit_lead_hours: row_opt_i64(row, "pre_debit_lead_hours"),
        auto_debit_afa_limit_minor: row_opt_paise(row, "auto_debit_afa_limit_minor")?,
        default_currency: CurrencyCode::parse(&row_str(row, "default_currency")?)?,
        price_minor: row_paise(row, "price_minor")?,
        prices: row_json_typed(row, "prices_json")?,
        sac_code: row_str(row, "sac_code")?,
        gst_rate_bps: row_u32(row, "gst_rate_bps")?,
        tax_inclusive: row_bool(row, "tax_inclusive")?,
        platform_fee_mode: PlatformFeeMode::parse(&row_str(row, "platform_fee_mode")?)?,
        platform_fee_bps: row_u32(row, "platform_fee_bps")?,
        platform_fee_flat_minor: row_paise(row, "platform_fee_flat_minor")?,
        platform_fee_min_minor: row_opt_paise(row, "platform_fee_min_minor")?,
        platform_fee_max_minor: row_opt_paise(row, "platform_fee_max_minor")?,
        platform_fee_tiers_json: row_str(row, "platform_fee_tiers_json")?,
        max_staff: row_i64(row, "max_staff")?,
        max_products: row_i64(row, "max_products")?,
        max_locations: row_i64(row, "max_locations")?,
        max_custom_domains: row_i64(row, "max_custom_domains")?,
        max_webhooks: row_i64(row, "max_webhooks")?,
        b2_storage_quota_bytes: row_i64(row, "b2_storage_quota_bytes")?,
        max_single_video_bytes: row_i64(row, "max_single_video_bytes")?,
        d1_storage_quota_bytes: row_i64(row, "d1_storage_quota_bytes")?,
        d1_monthly_writes_limit: row_i64(row, "d1_monthly_writes_limit")?,
        ai_monthly_builds_limit: row_i64(row, "ai_monthly_builds_limit")?,
        ai_monthly_tokens_limit: row_i64(row, "ai_monthly_tokens_limit")?,
        api_rpm_limit: row_i64(row, "api_rpm_limit")?,
        api_monthly_requests_limit: row_i64(row, "api_monthly_requests_limit")?,
        emails_monthly_limit: row_i64(row, "emails_monthly_limit")?,
        feature_flags: row_json_typed(row, "feature_flags_json")?,
        custom_quotas: row_json_typed(row, "custom_quotas_json")?,
        overage_rates: row_json_typed(row, "overage_rates_json")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_coupon_row(row: &Map<String, Value>) -> Result<PlatformPlanCouponDto, EngineError> {
    let currency_code = match row_opt_str(row, "currency_code") {
        Some(raw) => Some(CurrencyCode::parse(&raw)?),
        None => None,
    };
    Ok(PlatformPlanCouponDto {
        id: row_typed_id(row, "id")?,
        code: row_str(row, "code")?,
        discount_kind: PlatformCouponDiscountKind::parse(&row_str(row, "discount_kind")?)?,
        value: row_i64(row, "value")?,
        currency_code,
        max_discount_minor: row_opt_paise(row, "max_discount_minor")?,
        duration_cycles: row_opt_u32(row, "duration_cycles")?,
        stack_with_intro: row_bool(row, "stack_with_intro")?,
        max_redemptions: row_opt_u32(row, "max_redemptions")?,
        redeemed_count: row_u32(row, "redeemed_count")?,
        eligible_plan_keys: row_json_typed(row, "eligible_plan_keys_json")?,
        partner_id: row_opt_typed_id(row, "partner_id")?,
        valid_from_ms: row_opt_i64(row, "valid_from_ms"),
        valid_until_ms: row_opt_i64(row, "valid_until_ms"),
        is_active: row_bool(row, "is_active")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
