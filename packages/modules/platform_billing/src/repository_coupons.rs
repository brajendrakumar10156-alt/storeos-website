//! D1/SQLite repository for promotional & partner coupons (`platform_plan_coupons`).

use crate::decoders_plans::decode_coupon_row;
use crate::models::PlatformPlanCouponDto;
use crate::repository::{bool_sql, opt_i64_sql, opt_paise_sql, opt_u32_sql, ser_json};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, PlatformCouponId};

pub struct PlatformCouponRepository;

impl PlatformCouponRepository {
    pub async fn find_coupon_by_code(
        store: &dyn SqlStore,
        code: &str,
    ) -> Result<Option<PlatformPlanCouponDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_plan_coupons WHERE code = ? LIMIT 1",
                vec![code.trim().to_ascii_uppercase().into()],
            )
            .await?;
        row.as_ref().map(decode_coupon_row).transpose()
    }

    pub async fn find_coupon_by_id(
        store: &dyn SqlStore,
        coupon_id: &PlatformCouponId,
    ) -> Result<Option<PlatformPlanCouponDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM platform_plan_coupons WHERE id = ? LIMIT 1",
                vec![coupon_id.into()],
            )
            .await?;
        row.as_ref().map(decode_coupon_row).transpose()
    }

    pub fn insert_coupon_stmt(c: &PlatformPlanCouponDto) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_plan_coupons (
                id, code, discount_kind, value, currency_code, max_discount_minor,
                duration_cycles, stack_with_intro, max_redemptions, redeemed_count,
                eligible_plan_keys_json, partner_id, valid_from_ms, valid_until_ms,
                is_active, version, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&c.id).into(),
                c.code.as_str().into(),
                c.discount_kind.as_str().into(),
                c.value.into(),
                c.currency_code
                    .map(|cc| SqlValue::Text(cc.as_str().to_string()))
                    .unwrap_or(SqlValue::Null),
                opt_paise_sql(c.max_discount_minor),
                opt_u32_sql(c.duration_cycles),
                bool_sql(c.stack_with_intro),
                opt_u32_sql(c.max_redemptions),
                i64::from(c.redeemed_count).into(),
                ser_json(&c.eligible_plan_keys)?.into(),
                c.partner_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                opt_i64_sql(c.valid_from_ms),
                opt_i64_sql(c.valid_until_ms),
                bool_sql(c.is_active),
                c.version.into(),
                c.created_at_ms.into(),
                c.updated_at_ms.into(),
            ],
        ))
    }

    pub fn increment_coupon_redemption_stmt(
        coupon_id: &PlatformCouponId,
        expected_version: i64,
        now_ms: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE platform_plan_coupons
             SET redeemed_count = redeemed_count + 1, version = version + 1, updated_at_ms = ?
             WHERE id = ? AND version = ? AND is_active = 1
             AND (max_redemptions IS NULL OR redeemed_count < max_redemptions)",
            vec![now_ms.into(), coupon_id.into(), expected_version.into()],
        )
    }
}
