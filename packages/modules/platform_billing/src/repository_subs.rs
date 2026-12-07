//! D1/SQLite repository for tenant subscriptions & entitlement overrides.

use crate::decoders::{
    decode_entitlement_overrides_row, decode_subscription_row, decode_subscription_security_fields,
};
use crate::models::{TenantEntitlementOverridesDto, TenantPlatformSubscriptionDto};
use crate::repository::{bool_sql, opt_i64_sql, opt_str_sql, opt_u32_sql, ser_json};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, PlatformSubscriptionId, ShopId};

pub struct PlatformSubscriptionRepository;

impl PlatformSubscriptionRepository {
    pub async fn find_subscription_by_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<TenantPlatformSubscriptionDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM tenant_platform_subscriptions WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        row.as_ref().map(decode_subscription_row).transpose()
    }

    pub async fn find_subscription_by_id(
        store: &dyn SqlStore,
        sub_id: &PlatformSubscriptionId,
    ) -> Result<Option<TenantPlatformSubscriptionDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM tenant_platform_subscriptions WHERE id = ? LIMIT 1",
                vec![sub_id.into()],
            )
            .await?;
        row.as_ref().map(decode_subscription_row).transpose()
    }

    pub async fn find_subscription_security_fields(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<(Option<String>, Option<i64>, Option<String>)>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT billing_client_secret_hmac, billing_secret_expires_at_ms, domain_binding_hash
                 FROM tenant_platform_subscriptions WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        Ok(row.as_ref().map(decode_subscription_security_fields))
    }

    pub async fn list_due_pre_debit_subs(
        store: &dyn SqlStore,
        now_ms: i64,
        limit: u32,
    ) -> Result<Vec<TenantPlatformSubscriptionDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tenant_platform_subscriptions
                 WHERE state IN ('TRIAL', 'ACTIVE')
                 AND pre_debit_notify_at_ms IS NOT NULL
                 AND pre_debit_notify_at_ms <= ?
                 AND next_billing_at_ms > ?
                 ORDER BY pre_debit_notify_at_ms ASC LIMIT ?",
                vec![now_ms.into(), now_ms.into(), i64::from(limit).into()],
            )
            .await?;
        res.rows.iter().map(decode_subscription_row).collect()
    }

    pub async fn list_due_billing_subs(
        store: &dyn SqlStore,
        now_ms: i64,
        limit: u32,
    ) -> Result<Vec<TenantPlatformSubscriptionDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tenant_platform_subscriptions
                 WHERE (
                    (state IN ('TRIAL', 'ACTIVE') AND next_billing_at_ms <= ?)
                    OR (state = 'PAST_DUE_GRACE' AND next_retry_at_ms IS NOT NULL AND next_retry_at_ms <= ?)
                 )
                 ORDER BY next_billing_at_ms ASC LIMIT ?",
                vec![now_ms.into(), now_ms.into(), i64::from(limit).into()],
            )
            .await?;
        res.rows.iter().map(decode_subscription_row).collect()
    }

    pub async fn list_expired_grace_subs(
        store: &dyn SqlStore,
        now_ms: i64,
        limit: u32,
    ) -> Result<Vec<TenantPlatformSubscriptionDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tenant_platform_subscriptions
                 WHERE state = 'PAST_DUE_GRACE' AND grace_ends_at_ms IS NOT NULL AND grace_ends_at_ms <= ?
                 ORDER BY grace_ends_at_ms ASC LIMIT ?",
                vec![now_ms.into(), i64::from(limit).into()],
            )
            .await?;
        res.rows.iter().map(decode_subscription_row).collect()
    }

    pub async fn list_all_subscriptions(
        store: &dyn SqlStore,
        limit: u32,
    ) -> Result<Vec<TenantPlatformSubscriptionDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tenant_platform_subscriptions ORDER BY created_at_ms ASC LIMIT ?",
                vec![i64::from(limit).into()],
            )
            .await?;
        res.rows.iter().map(decode_subscription_row).collect()
    }

    pub fn insert_subscription_stmt(
        s: &TenantPlatformSubscriptionDto,
        secret_hmac: Option<&str>,
        secret_exp_ms: Option<i64>,
        domain_hash: Option<&str>,
    ) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO tenant_platform_subscriptions (
                id, shop_id, plan_id, plan_key, plan_version, mandate_id, coupon_id,
                remaining_coupon_cycles, remaining_intro_cycles, state, is_grandfathered,
                plan_snapshot_json, timezone, timezone_offset_secs, anchor_day, anchor_month,
                billing_interval, interval_count, follow_calendar_months, currency_code,
                contracted_price_minor, credit_balance_minor, receivable_balance_minor,
                gst_treatment, buyer_country_code, buyer_state_code, buyer_gstin,
                tax_inclusive, b2b_net_terms_days, started_at_ms, trial_starts_at_ms,
                trial_ends_at_ms, current_period_start_ms, current_period_end_ms,
                next_billing_at_ms, pre_debit_notify_at_ms, grace_ends_at_ms, halted_at_ms,
                halt_reason, dunning_attempt, max_dunning_attempts, next_retry_at_ms,
                cancel_at_period_end, canceled_at_ms, cancel_reason, billing_client_secret_hmac,
                billing_secret_expires_at_ms, domain_binding_hash, last_error_code,
                last_error_message, metadata_json, version, created_at_ms, updated_at_ms
            ) VALUES (
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
            )",
            vec![
                (&s.id).into(),
                (&s.shop_id).into(),
                (&s.plan_id).into(),
                s.plan_key.as_str().into(),
                s.plan_version.into(),
                s.mandate_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                s.coupon_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                i64::from(s.remaining_coupon_cycles).into(),
                i64::from(s.remaining_intro_cycles).into(),
                s.state.as_str().into(),
                bool_sql(s.is_grandfathered),
                ser_json(&s.plan_snapshot)?.into(),
                s.timezone.as_str().into(),
                i64::from(s.timezone_offset_secs).into(),
                i64::from(s.anchor_day).into(),
                i64::from(s.anchor_month).into(),
                s.billing_interval.as_str().into(),
                i64::from(s.interval_count).into(),
                bool_sql(s.follow_calendar_months),
                s.currency_code.as_str().into(),
                s.contracted_price_minor.0.into(),
                s.credit_balance_minor.0.into(),
                s.receivable_balance_minor.0.into(),
                s.gst_treatment.as_str().into(),
                s.buyer_country_code.as_str().into(),
                s.buyer_state_code.as_str().into(),
                opt_str_sql(s.buyer_gstin.as_deref()),
                bool_sql(s.tax_inclusive),
                i64::from(s.b2b_net_terms_days).into(),
                s.started_at_ms.into(),
                opt_i64_sql(s.trial_starts_at_ms),
                opt_i64_sql(s.trial_ends_at_ms),
                s.current_period_start_ms.into(),
                s.current_period_end_ms.into(),
                s.next_billing_at_ms.into(),
                opt_i64_sql(s.pre_debit_notify_at_ms),
                opt_i64_sql(s.grace_ends_at_ms),
                opt_i64_sql(s.halted_at_ms),
                opt_str_sql(s.halt_reason.as_deref()),
                i64::from(s.dunning_attempt).into(),
                i64::from(s.max_dunning_attempts).into(),
                opt_i64_sql(s.next_retry_at_ms),
                bool_sql(s.cancel_at_period_end),
                opt_i64_sql(s.canceled_at_ms),
                opt_str_sql(s.cancel_reason.as_deref()),
                opt_str_sql(secret_hmac),
                opt_i64_sql(secret_exp_ms),
                opt_str_sql(domain_hash),
                opt_str_sql(s.last_error_code.as_deref()),
                opt_str_sql(s.last_error_message.as_deref()),
                ser_json(&s.metadata)?.into(),
                s.version.into(),
                s.created_at_ms.into(),
                s.updated_at_ms.into(),
            ],
        ))
    }

    pub fn update_subscription_stmt(
        s: &TenantPlatformSubscriptionDto,
        expected_version: i64,
    ) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "UPDATE tenant_platform_subscriptions SET
                plan_id = ?, plan_key = ?, plan_version = ?, mandate_id = ?, coupon_id = ?,
                remaining_coupon_cycles = ?, remaining_intro_cycles = ?, state = ?,
                is_grandfathered = ?, plan_snapshot_json = ?, anchor_day = ?, anchor_month = ?,
                billing_interval = ?, interval_count = ?, follow_calendar_months = ?,
                currency_code = ?, contracted_price_minor = ?, credit_balance_minor = ?,
                receivable_balance_minor = ?, gst_treatment = ?, buyer_state_code = ?,
                buyer_gstin = ?, tax_inclusive = ?, b2b_net_terms_days = ?,
                current_period_start_ms = ?, current_period_end_ms = ?, next_billing_at_ms = ?,
                pre_debit_notify_at_ms = ?, grace_ends_at_ms = ?, halted_at_ms = ?,
                halt_reason = ?, dunning_attempt = ?, max_dunning_attempts = ?,
                next_retry_at_ms = ?, cancel_at_period_end = ?, canceled_at_ms = ?,
                cancel_reason = ?, last_error_code = ?, last_error_message = ?,
                metadata_json = ?, version = version + 1, updated_at_ms = ?
            WHERE id = ? AND shop_id = ? AND version = ?",
            vec![
                (&s.plan_id).into(),
                s.plan_key.as_str().into(),
                s.plan_version.into(),
                s.mandate_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                s.coupon_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                i64::from(s.remaining_coupon_cycles).into(),
                i64::from(s.remaining_intro_cycles).into(),
                s.state.as_str().into(),
                bool_sql(s.is_grandfathered),
                ser_json(&s.plan_snapshot)?.into(),
                i64::from(s.anchor_day).into(),
                i64::from(s.anchor_month).into(),
                s.billing_interval.as_str().into(),
                i64::from(s.interval_count).into(),
                bool_sql(s.follow_calendar_months),
                s.currency_code.as_str().into(),
                s.contracted_price_minor.0.into(),
                s.credit_balance_minor.0.into(),
                s.receivable_balance_minor.0.into(),
                s.gst_treatment.as_str().into(),
                s.buyer_state_code.as_str().into(),
                opt_str_sql(s.buyer_gstin.as_deref()),
                bool_sql(s.tax_inclusive),
                i64::from(s.b2b_net_terms_days).into(),
                s.current_period_start_ms.into(),
                s.current_period_end_ms.into(),
                s.next_billing_at_ms.into(),
                opt_i64_sql(s.pre_debit_notify_at_ms),
                opt_i64_sql(s.grace_ends_at_ms),
                opt_i64_sql(s.halted_at_ms),
                opt_str_sql(s.halt_reason.as_deref()),
                i64::from(s.dunning_attempt).into(),
                i64::from(s.max_dunning_attempts).into(),
                opt_i64_sql(s.next_retry_at_ms),
                bool_sql(s.cancel_at_period_end),
                opt_i64_sql(s.canceled_at_ms),
                opt_str_sql(s.cancel_reason.as_deref()),
                opt_str_sql(s.last_error_code.as_deref()),
                opt_str_sql(s.last_error_message.as_deref()),
                ser_json(&s.metadata)?.into(),
                s.updated_at_ms.into(),
                (&s.id).into(),
                (&s.shop_id).into(),
                expected_version.into(),
            ],
        ))
    }

    pub fn update_subscription_security_stmt(
        shop_id: &ShopId,
        expected_version: i64,
        domain_binding_hash: Option<&str>,
        clear_secret: bool,
        now_ms: i64,
    ) -> SqlStmt {
        if clear_secret {
            SqlStmt::new(
                "UPDATE tenant_platform_subscriptions
                 SET domain_binding_hash = ?, billing_client_secret_hmac = NULL, billing_secret_expires_at_ms = NULL,
                     version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND version = ?",
                vec![opt_str_sql(domain_binding_hash), now_ms.into(), shop_id.into(), expected_version.into()],
            )
        } else {
            SqlStmt::new(
                "UPDATE tenant_platform_subscriptions
                 SET domain_binding_hash = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND version = ?",
                vec![opt_str_sql(domain_binding_hash), now_ms.into(), shop_id.into(), expected_version.into()],
            )
        }
    }

    pub async fn find_overrides_by_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<TenantEntitlementOverridesDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM tenant_entitlement_overrides WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        row.as_ref().map(decode_entitlement_overrides_row).transpose()
    }

    pub fn upsert_overrides_stmt(
        ov: &TenantEntitlementOverridesDto,
    ) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO tenant_entitlement_overrides (
                shop_id, extra_staff, extra_products, extra_locations, extra_custom_domains,
                extra_webhooks, extra_b2_bytes, extra_d1_writes, extra_ai_builds, extra_ai_tokens,
                custom_quotas_json, feature_overrides_json, override_gmv_fee_bps,
                flex_overage_enabled, flex_overage_cap_minor, allow_overage_from_wallet,
                no_dunning_followup, version, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(shop_id) DO UPDATE SET
                extra_staff = excluded.extra_staff,
                extra_products = excluded.extra_products,
                extra_locations = excluded.extra_locations,
                extra_custom_domains = excluded.extra_custom_domains,
                extra_webhooks = excluded.extra_webhooks,
                extra_b2_bytes = excluded.extra_b2_bytes,
                extra_d1_writes = excluded.extra_d1_writes,
                extra_ai_builds = excluded.extra_ai_builds,
                extra_ai_tokens = excluded.extra_ai_tokens,
                custom_quotas_json = excluded.custom_quotas_json,
                feature_overrides_json = excluded.feature_overrides_json,
                override_gmv_fee_bps = excluded.override_gmv_fee_bps,
                flex_overage_enabled = excluded.flex_overage_enabled,
                flex_overage_cap_minor = excluded.flex_overage_cap_minor,
                allow_overage_from_wallet = excluded.allow_overage_from_wallet,
                no_dunning_followup = excluded.no_dunning_followup,
                version = tenant_entitlement_overrides.version + 1,
                updated_at_ms = excluded.updated_at_ms",
            vec![
                (&ov.shop_id).into(),
                ov.extra_staff.into(),
                ov.extra_products.into(),
                ov.extra_locations.into(),
                ov.extra_custom_domains.into(),
                ov.extra_webhooks.into(),
                ov.extra_b2_bytes.into(),
                ov.extra_d1_writes.into(),
                ov.extra_ai_builds.into(),
                ov.extra_ai_tokens.into(),
                ser_json(&ov.custom_quotas)?.into(),
                ser_json(&ov.feature_overrides)?.into(),
                opt_u32_sql(ov.override_gmv_fee_bps),
                bool_sql(ov.flex_overage_enabled),
                ov.flex_overage_cap_minor.0.into(),
                bool_sql(ov.allow_overage_from_wallet),
                bool_sql(ov.no_dunning_followup),
                ov.version.into(),
                ov.updated_at_ms.into(),
            ],
        ))
    }
}
