//! D1/SQLite repository for global controls, dynamic versioned plans & coupons.

use crate::decoders_plans::{decode_global_controls_row, decode_plan_row};
use crate::models::{PlatformGlobalControlsDto, PlatformPlanDto};
use serde::Serialize;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    CurrencyCode, EngineError, FindParams, Paise, PaginatedResponse, PlatformPlanId,
};
use storeos_mod_common::{normalize_limit_offset, row_i64};

pub(crate) fn bool_sql(v: bool) -> SqlValue {
    SqlValue::Int(if v { 1 } else { 0 })
}

pub(crate) fn opt_bool_sql(v: Option<bool>) -> SqlValue {
    match v {
        Some(b) => bool_sql(b),
        None => SqlValue::Null,
    }
}

pub(crate) fn opt_i64_sql(v: Option<i64>) -> SqlValue {
    v.map(SqlValue::Int).unwrap_or(SqlValue::Null)
}

pub(crate) fn opt_u32_sql(v: Option<u32>) -> SqlValue {
    v.map(|x| SqlValue::Int(i64::from(x)))
        .unwrap_or(SqlValue::Null)
}

pub(crate) fn opt_paise_sql(v: Option<Paise>) -> SqlValue {
    v.map(|p| SqlValue::Int(p.0)).unwrap_or(SqlValue::Null)
}

pub(crate) fn opt_str_sql(v: Option<&str>) -> SqlValue {
    v.map(|s| SqlValue::Text(s.to_string()))
        .unwrap_or(SqlValue::Null)
}

pub(crate) fn ser_json<T: Serialize>(v: &T) -> Result<String, EngineError> {
    serde_json::to_string(v).map_err(|e| EngineError::Permanent(format!("JSON encode failed: {e}")))
}

pub struct PlatformBillingRepository;

impl PlatformBillingRepository {
    pub fn default_global_controls(now_ms: i64) -> PlatformGlobalControlsDto {
        PlatformGlobalControlsDto {
            self_signup_enabled: true,
            turnstile_required_on_signup: true,
            allow_new_free_trials: true,
            allow_ai_generation: true,
            allow_custom_domains: true,
            maintenance_mode: false,
            usd_inr_effective_rate_bps: 8500,
            seller_legal_name: "StoreOS Platform Technologies Pvt Ltd".to_string(),
            seller_gstin: None,
            seller_state_code: "27".to_string(),
            seller_lut_number: None,
            seller_lut_valid_from_ms: None,
            seller_lut_valid_until_ms: None,
            default_sac_code: "998314".to_string(),
            default_gst_rate_bps: 1800,
            default_grace_period_days: 3,
            default_dunning_max_attempts: 3,
            default_require_rbi_pre_debit: true,
            default_pre_debit_lead_hours: 26,
            default_auto_debit_afa_limit_minor: Paise(1_500_000),
            default_tds_section: "194O".to_string(),
            default_tds_fy_threshold_minor: Paise(50_000_000),
            default_tds_rate_bps: 100,
            default_no_pan_tds_rate_bps: 500,
            metadata: serde_json::Map::new(),
            version: 1,
            updated_at_ms: now_ms,
        }
    }

    pub async fn get_or_init_global_controls(
        store: &dyn SqlStore,
        now_ms: i64,
    ) -> Result<PlatformGlobalControlsDto, EngineError> {
        if let Some(row) = store
            .query_one_opt(
                "SELECT * FROM platform_global_controls WHERE id = 'GLOBAL' LIMIT 1",
                vec![],
            )
            .await?
        {
            return decode_global_controls_row(&row);
        }
        let def = Self::default_global_controls(now_ms);
        let meta = ser_json(&def.metadata)?;
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT OR IGNORE INTO platform_global_controls (
                    id, self_signup_enabled, turnstile_required_on_signup, allow_new_free_trials,
                    allow_ai_generation, allow_custom_domains, maintenance_mode, usd_inr_effective_rate_bps,
                    seller_legal_name, seller_gstin, seller_state_code, seller_lut_number,
                    seller_lut_valid_from_ms, seller_lut_valid_until_ms, default_sac_code, default_gst_rate_bps,
                    default_grace_period_days, default_dunning_max_attempts, default_require_rbi_pre_debit,
                    default_pre_debit_lead_hours, default_auto_debit_afa_limit_minor, default_tds_section,
                    default_tds_fy_threshold_minor, default_tds_rate_bps, default_no_pan_tds_rate_bps,
                    metadata_json, version, updated_at_ms
                ) VALUES (
                    'GLOBAL', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?
                )",
                vec![
                    bool_sql(def.self_signup_enabled),
                    bool_sql(def.turnstile_required_on_signup),
                    bool_sql(def.allow_new_free_trials),
                    bool_sql(def.allow_ai_generation),
                    bool_sql(def.allow_custom_domains),
                    bool_sql(def.maintenance_mode),
                    i64::from(def.usd_inr_effective_rate_bps).into(),
                    def.seller_legal_name.clone().into(),
                    opt_str_sql(def.seller_gstin.as_deref()),
                    def.seller_state_code.clone().into(),
                    opt_str_sql(def.seller_lut_number.as_deref()),
                    opt_i64_sql(def.seller_lut_valid_from_ms),
                    opt_i64_sql(def.seller_lut_valid_until_ms),
                    def.default_sac_code.clone().into(),
                    i64::from(def.default_gst_rate_bps).into(),
                    i64::from(def.default_grace_period_days).into(),
                    i64::from(def.default_dunning_max_attempts).into(),
                    bool_sql(def.default_require_rbi_pre_debit),
                    def.default_pre_debit_lead_hours.into(),
                    def.default_auto_debit_afa_limit_minor.0.into(),
                    def.default_tds_section.clone().into(),
                    def.default_tds_fy_threshold_minor.0.into(),
                    i64::from(def.default_tds_rate_bps).into(),
                    i64::from(def.default_no_pan_tds_rate_bps).into(),
                    meta.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_global_controls WHERE id = 'GLOBAL' LIMIT 1",
                vec![],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "platform_global_controls".to_string(),
                id: "GLOBAL".to_string(),
            })?;
        decode_global_controls_row(&row)
    }

    pub fn update_global_controls_stmt(
        ctrl: &PlatformGlobalControlsDto,
        expected_version: i64,
    ) -> Result<SqlStmt, EngineError> {
        let meta = ser_json(&ctrl.metadata)?;
        Ok(SqlStmt::new(
            "UPDATE platform_global_controls SET
                self_signup_enabled = ?, turnstile_required_on_signup = ?, allow_new_free_trials = ?,
                allow_ai_generation = ?, allow_custom_domains = ?, maintenance_mode = ?,
                usd_inr_effective_rate_bps = ?, seller_legal_name = ?, seller_gstin = ?,
                seller_state_code = ?, seller_lut_number = ?, seller_lut_valid_from_ms = ?,
                seller_lut_valid_until_ms = ?, default_sac_code = ?, default_gst_rate_bps = ?,
                default_grace_period_days = ?, default_dunning_max_attempts = ?,
                default_require_rbi_pre_debit = ?, default_pre_debit_lead_hours = ?,
                default_auto_debit_afa_limit_minor = ?, default_tds_section = ?,
                default_tds_fy_threshold_minor = ?, default_tds_rate_bps = ?,
                default_no_pan_tds_rate_bps = ?, metadata_json = ?,
                version = version + 1, updated_at_ms = ?
            WHERE id = 'GLOBAL' AND version = ?",
            vec![
                bool_sql(ctrl.self_signup_enabled),
                bool_sql(ctrl.turnstile_required_on_signup),
                bool_sql(ctrl.allow_new_free_trials),
                bool_sql(ctrl.allow_ai_generation),
                bool_sql(ctrl.allow_custom_domains),
                bool_sql(ctrl.maintenance_mode),
                i64::from(ctrl.usd_inr_effective_rate_bps).into(),
                ctrl.seller_legal_name.as_str().into(),
                opt_str_sql(ctrl.seller_gstin.as_deref()),
                ctrl.seller_state_code.as_str().into(),
                opt_str_sql(ctrl.seller_lut_number.as_deref()),
                opt_i64_sql(ctrl.seller_lut_valid_from_ms),
                opt_i64_sql(ctrl.seller_lut_valid_until_ms),
                ctrl.default_sac_code.as_str().into(),
                i64::from(ctrl.default_gst_rate_bps).into(),
                i64::from(ctrl.default_grace_period_days).into(),
                i64::from(ctrl.default_dunning_max_attempts).into(),
                bool_sql(ctrl.default_require_rbi_pre_debit),
                ctrl.default_pre_debit_lead_hours.into(),
                ctrl.default_auto_debit_afa_limit_minor.0.into(),
                ctrl.default_tds_section.as_str().into(),
                ctrl.default_tds_fy_threshold_minor.0.into(),
                i64::from(ctrl.default_tds_rate_bps).into(),
                i64::from(ctrl.default_no_pan_tds_rate_bps).into(),
                meta.into(),
                ctrl.updated_at_ms.into(),
                expected_version.into(),
            ],
        ))
    }

    pub async fn find_plan_by_id(
        store: &dyn SqlStore,
        plan_id: &PlatformPlanId,
    ) -> Result<Option<PlatformPlanDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_plans WHERE id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![plan_id.into()],
            )
            .await?;
        row.as_ref().map(decode_plan_row).transpose()
    }

    pub async fn find_plan_by_key_and_version(
        store: &dyn SqlStore,
        plan_key: &str,
        plan_version: i64,
    ) -> Result<Option<PlatformPlanDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_plans WHERE plan_key = ? AND plan_version = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![plan_key.trim().to_ascii_lowercase().into(), plan_version.into()],
            )
            .await?;
        row.as_ref().map(decode_plan_row).transpose()
    }

    pub async fn find_latest_plan_by_key(
        store: &dyn SqlStore,
        plan_key: &str,
    ) -> Result<Option<PlatformPlanDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_plans WHERE plan_key = ? AND deleted_at_ms IS NULL ORDER BY plan_version DESC LIMIT 1",
                vec![plan_key.trim().to_ascii_lowercase().into()],
            )
            .await?;
        row.as_ref().map(decode_plan_row).transpose()
    }

    pub async fn list_plans(
        store: &dyn SqlStore,
        public_only: bool,
        active_only: bool,
        currency_filter: Option<CurrencyCode>,
        take: Option<u32>,
        skip: Option<u64>,
    ) -> Result<PaginatedResponse<PlatformPlanDto>, EngineError> {
        let skip_val = skip.unwrap_or(0);
        let (page, limit, offset) = normalize_limit_offset(take, skip_val, 50)?;
        let mut clauses = vec!["deleted_at_ms IS NULL"];
        let mut params: Vec<SqlValue> = Vec::new();
        if public_only {
            clauses.push("is_public = 1");
            clauses.push("is_legacy_only = 0");
        }
        if active_only {
            clauses.push("is_active = 1");
        }
        let where_sql = clauses.join(" AND ");
        let count_row = store
            .query_one_opt(
                &format!("SELECT COUNT(1) AS total FROM platform_plans WHERE {where_sql}"),
                params.clone(),
            )
            .await?;
        let total = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "total").ok())
            .unwrap_or(0)
            .max(0) as u64;
        params.push(limit.into());
        params.push(offset.into());
        let rows = store
            .query_all(
                &format!(
                    "SELECT p.* FROM platform_plans p WHERE {where_sql}
                     AND p.plan_version = (SELECT MAX(p2.plan_version) FROM platform_plans p2 WHERE p2.plan_key = p.plan_key AND p2.deleted_at_ms IS NULL)
                     ORDER BY p.sort_order ASC, p.plan_key ASC LIMIT ? OFFSET ?"
                ),
                params,
            )
            .await?;
        let mut out: Vec<PlatformPlanDto> = rows
            .rows
            .iter()
            .map(decode_plan_row)
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(cur) = currency_filter {
            out.retain(|p| p.default_currency == cur || p.prices.contains_key(cur.as_str()));
        }
        let fp = FindParams {
            limit: page,
            offset: skip_val,
            ..Default::default()
        };
        Ok(PaginatedResponse::from_offset(out, total, &fp))
    }

    pub fn insert_plan_stmt(p: &PlatformPlanDto) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_plans (
                id, plan_key, plan_version, display_name, description, sort_order,
                is_active, is_public, is_legacy_only, billing_interval, interval_count,
                follow_calendar_months, anchor_day_policy, custom_anchor_day, trial_days,
                trial_requires_mandate, intro_price_minor, intro_cycles, grace_period_days,
                max_dunning_attempts, require_rbi_pre_debit, pre_debit_lead_hours,
                auto_debit_afa_limit_minor, default_currency, price_minor, prices_json,
                sac_code, gst_rate_bps, tax_inclusive, platform_fee_mode, platform_fee_bps,
                platform_fee_flat_minor, platform_fee_min_minor, platform_fee_max_minor,
                platform_fee_tiers_json, max_staff, max_products, max_locations,
                max_custom_domains, max_webhooks, b2_storage_quota_bytes, max_single_video_bytes,
                d1_storage_quota_bytes, d1_monthly_writes_limit, ai_monthly_builds_limit,
                ai_monthly_tokens_limit, api_rpm_limit, api_monthly_requests_limit,
                emails_monthly_limit, feature_flags_json, custom_quotas_json,
                overage_rates_json, metadata_json, version, created_at_ms, updated_at_ms
            ) VALUES (
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
            )",
            vec![
                (&p.id).into(),
                p.plan_key.as_str().into(),
                p.plan_version.into(),
                p.display_name.as_str().into(),
                opt_str_sql(p.description.as_deref()),
                p.sort_order.into(),
                bool_sql(p.is_active),
                bool_sql(p.is_public),
                bool_sql(p.is_legacy_only),
                p.billing_interval.as_str().into(),
                i64::from(p.interval_count).into(),
                bool_sql(p.follow_calendar_months),
                p.anchor_day_policy.as_str().into(),
                p.custom_anchor_day.map(|d| SqlValue::Int(i64::from(d))).unwrap_or(SqlValue::Null),
                i64::from(p.trial_days).into(),
                bool_sql(p.trial_requires_mandate),
                opt_paise_sql(p.intro_price_minor),
                i64::from(p.intro_cycles).into(),
                opt_u32_sql(p.grace_period_days),
                opt_u32_sql(p.max_dunning_attempts),
                opt_bool_sql(p.require_rbi_pre_debit),
                opt_i64_sql(p.pre_debit_lead_hours),
                opt_paise_sql(p.auto_debit_afa_limit_minor),
                p.default_currency.as_str().into(),
                p.price_minor.0.into(),
                ser_json(&p.prices)?.into(),
                p.sac_code.as_str().into(),
                i64::from(p.gst_rate_bps).into(),
                bool_sql(p.tax_inclusive),
                p.platform_fee_mode.as_str().into(),
                i64::from(p.platform_fee_bps).into(),
                p.platform_fee_flat_minor.0.into(),
                opt_paise_sql(p.platform_fee_min_minor),
                opt_paise_sql(p.platform_fee_max_minor),
                p.platform_fee_tiers_json.as_str().into(),
                p.max_staff.into(),
                p.max_products.into(),
                p.max_locations.into(),
                p.max_custom_domains.into(),
                p.max_webhooks.into(),
                p.b2_storage_quota_bytes.into(),
                p.max_single_video_bytes.into(),
                p.d1_storage_quota_bytes.into(),
                p.d1_monthly_writes_limit.into(),
                p.ai_monthly_builds_limit.into(),
                p.ai_monthly_tokens_limit.into(),
                p.api_rpm_limit.into(),
                p.api_monthly_requests_limit.into(),
                p.emails_monthly_limit.into(),
                ser_json(&p.feature_flags)?.into(),
                ser_json(&p.custom_quotas)?.into(),
                ser_json(&p.overage_rates)?.into(),
                ser_json(&p.metadata)?.into(),
                p.version.into(),
                p.created_at_ms.into(),
                p.updated_at_ms.into(),
            ],
        ))
    }

    pub fn update_plan_in_place_stmt(
        p: &PlatformPlanDto,
        expected_version: i64,
    ) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "UPDATE platform_plans SET
                display_name = ?, description = ?, sort_order = ?, is_active = ?,
                is_public = ?, is_legacy_only = ?, price_minor = ?, prices_json = ?,
                platform_fee_bps = ?, max_staff = ?, max_products = ?, max_custom_domains = ?,
                ai_monthly_builds_limit = ?, ai_monthly_tokens_limit = ?,
                feature_flags_json = ?, custom_quotas_json = ?, overage_rates_json = ?,
                version = version + 1, updated_at_ms = ?
            WHERE id = ? AND version = ?",
            vec![
                p.display_name.as_str().into(),
                opt_str_sql(p.description.as_deref()),
                p.sort_order.into(),
                bool_sql(p.is_active),
                bool_sql(p.is_public),
                bool_sql(p.is_legacy_only),
                p.price_minor.0.into(),
                ser_json(&p.prices)?.into(),
                i64::from(p.platform_fee_bps).into(),
                p.max_staff.into(),
                p.max_products.into(),
                p.max_custom_domains.into(),
                p.ai_monthly_builds_limit.into(),
                p.ai_monthly_tokens_limit.into(),
                ser_json(&p.feature_flags)?.into(),
                ser_json(&p.custom_quotas)?.into(),
                ser_json(&p.overage_rates)?.into(),
                p.updated_at_ms.into(),
                (&p.id).into(),
                expected_version.into(),
            ],
        ))
    }
}
