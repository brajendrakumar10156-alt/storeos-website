//! Operational Repository Queries: atomic OTP counters, opt-out & suppression checks,
//! and high-bounce security auto-pause guard.

use crate::errors::FailureCode;
use crate::models::{EmailDeliveryMode, OrchestratorChannel, StoreNotificationPolicyDto};
use crate::models_ops::CreateNotificationItemInput;
use crate::repository::build_in_app_alert_stmt;
use crate::service_shared::NotificationRuntimeContext;
use chrono::DateTime;
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::security::sanitize::canonicalize_email_key;
use storeos_kernel::types::{EngineError, RequestContext, ShopId};
use storeos_mod_common::{commit_with_outbox, row_bool, OutboxMutation};

pub fn utc_day_label(epoch_ms: i64) -> String {
    DateTime::from_timestamp_millis(epoch_ms)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string())
}

async fn query_counter_value(
    db: &dyn SqlStore,
    sql: &str,
    params: Vec<storeos_kernel::db::SqlValue>,
) -> Result<i64, EngineError> {
    let row = db.query_one_opt(sql, params).await?;
    Ok(row.and_then(|r| r.get("sent_count").and_then(Value::as_i64)).unwrap_or(0))
}

/// Checks ALL 3 OTP caps first (10-min IP, daily recipient, daily shop), then atomically increments
/// `otp_rate_buckets` + pure `otp_shop_daily_counters` so failed downstream checks NEVER burn quota.
#[allow(clippy::too_many_arguments)]
pub async fn increment_otp_shield_counters_atomic(
    db: &dyn SqlStore,
    shop_id: &ShopId,
    ip_bucket_key: &str,
    ip_cap: i64,
    recip_bucket_key: &str,
    recip_cap: i64,
    utc_day: &str,
    shop_cap: i64,
    enforce_shop_cap: bool,
    now_ms: i64,
) -> Result<(), EngineError> {
    let max_ip = ip_cap.max(1);
    let max_recip = recip_cap.max(1);
    let max_shop = shop_cap.max(1);

    let cur_ip = query_counter_value(
        db,
        "SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'IP_10M' AND bucket_key = ? LIMIT 1",
        vec![shop_id.into(), ip_bucket_key.into()],
    )
    .await?;
    if cur_ip >= max_ip {
        return Err(EngineError::RateLimited { retry_after_secs: 600 });
    }
    let cur_recip = query_counter_value(
        db,
        "SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'RECIP_DAY' AND bucket_key = ? LIMIT 1",
        vec![shop_id.into(), recip_bucket_key.into()],
    )
    .await?;
    if cur_recip >= max_recip {
        return Err(EngineError::RateLimited { retry_after_secs: 3600 });
    }
    if enforce_shop_cap {
        let cur_shop = query_counter_value(
            db,
            "SELECT sent_count FROM otp_shop_daily_counters WHERE shop_id = ? AND utc_day = ? LIMIT 1",
            vec![shop_id.into(), utc_day.into()],
        )
        .await?;
        if cur_shop >= max_shop {
            return Err(EngineError::RateLimited { retry_after_secs: 3600 });
        }
    }

    let mut stmts = vec![
        SqlStmt::new(
            "INSERT OR IGNORE INTO otp_rate_buckets (shop_id, scope, bucket_key, sent_count, updated_at_ms)
             VALUES (?, 'IP_10M', ?, 0, ?)",
            vec![shop_id.into(), ip_bucket_key.into(), now_ms.into()],
        ),
        SqlStmt::new(
            "INSERT OR IGNORE INTO otp_rate_buckets (shop_id, scope, bucket_key, sent_count, updated_at_ms)
             VALUES (?, 'RECIP_DAY', ?, 0, ?)",
            vec![shop_id.into(), recip_bucket_key.into(), now_ms.into()],
        ),
    ];
    if enforce_shop_cap {
        stmts.push(SqlStmt::new(
            "INSERT OR IGNORE INTO otp_shop_daily_counters (shop_id, utc_day, sent_count, updated_at_ms)
             VALUES (?, ?, 0, ?)",
            vec![shop_id.into(), utc_day.into(), now_ms.into()],
        ));
    }

    let guard_params = || {
        vec![
            shop_id.into(),
            ip_bucket_key.into(),
            max_ip.into(),
            shop_id.into(),
            recip_bucket_key.into(),
            max_recip.into(),
            enforce_shop_cap.into(),
            shop_id.into(),
            utc_day.into(),
            max_shop.into(),
        ]
    };

    let guard_ip = "AND COALESCE((SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'IP_10M' AND bucket_key = ?), 0) < ?
        AND COALESCE((SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'RECIP_DAY' AND bucket_key = ?), 0) < ?
        AND (? = 0 OR COALESCE((SELECT sent_count FROM otp_shop_daily_counters WHERE shop_id = ? AND utc_day = ?), 0) < ?)";
    let guard_recip = "AND COALESCE((SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'IP_10M' AND bucket_key = ?), 0) <= ?
        AND COALESCE((SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'RECIP_DAY' AND bucket_key = ?), 0) < ?
        AND (? = 0 OR COALESCE((SELECT sent_count FROM otp_shop_daily_counters WHERE shop_id = ? AND utc_day = ?), 0) < ?)";
    let guard_shop = "AND COALESCE((SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'IP_10M' AND bucket_key = ?), 0) <= ?
        AND COALESCE((SELECT sent_count FROM otp_rate_buckets WHERE shop_id = ? AND scope = 'RECIP_DAY' AND bucket_key = ?), 0) <= ?
        AND (? = 0 OR COALESCE((SELECT sent_count FROM otp_shop_daily_counters WHERE shop_id = ? AND utc_day = ?), 0) < ?)";

    let mut p1 = vec![now_ms.into(), shop_id.into(), ip_bucket_key.into(), max_ip.into()];
    p1.extend(guard_params());
    stmts.push(SqlStmt::new(
        format!(
            "UPDATE otp_rate_buckets SET sent_count = sent_count + 1, updated_at_ms = ?
             WHERE shop_id = ? AND scope = 'IP_10M' AND bucket_key = ? AND sent_count < ? {guard_ip}"
        ),
        p1,
    ));
    let mut p2 = vec![now_ms.into(), shop_id.into(), recip_bucket_key.into(), max_recip.into()];
    p2.extend(guard_params());
    stmts.push(SqlStmt::new(
        format!(
            "UPDATE otp_rate_buckets SET sent_count = sent_count + 1, updated_at_ms = ?
             WHERE shop_id = ? AND scope = 'RECIP_DAY' AND bucket_key = ? AND sent_count < ? {guard_recip}"
        ),
        p2,
    ));
    let shop_upd_idx = if enforce_shop_cap {
        let mut p3 = vec![now_ms.into(), shop_id.into(), utc_day.into(), max_shop.into()];
        p3.extend(guard_params());
        stmts.push(SqlStmt::new(
            format!(
                "UPDATE otp_shop_daily_counters SET sent_count = sent_count + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND utc_day = ? AND sent_count < ? {guard_shop}"
            ),
            p3,
        ));
        Some(stmts.len() - 1)
    } else {
        None
    };

    let upd_base = if enforce_shop_cap { 3 } else { 2 };
    let res = db.exec_batch_atomic(stmts).await?;
    if res.get(upd_base).map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::RateLimited { retry_after_secs: 600 });
    }
    if res.get(upd_base + 1).map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::RateLimited { retry_after_secs: 3600 });
    }
    if let Some(sidx) = shop_upd_idx
        && res.get(sidx).map(|r| r.rows_affected).unwrap_or(0) != 1
    {
        return Err(EngineError::RateLimited { retry_after_secs: 3600 });
    }
    Ok(())
}

pub async fn check_opt_out_or_suppressed(
    rt: &NotificationRuntimeContext<'_>,
    shop_id: &ShopId,
    clean_recipient: &str,
    item: &CreateNotificationItemInput,
) -> Result<Option<FailureCode>, EngineError> {
    if item.is_otp {
        return Ok(None);
    }

    let canonical_target = if item.channel == OrchestratorChannel::Email {
        canonicalize_email_key(clean_recipient)
    } else {
        clean_recipient.trim().to_ascii_lowercase()
    };
    let recip_hash = sha256_hex(canonical_target.as_bytes());
    if let Some(pref_row) = rt
        .store_db
        .query_one_opt(
            "SELECT opted_in FROM notification_preferences
             WHERE shop_id = ? AND recipient_sha256 = ? AND channel = ? AND topic_key = ? LIMIT 1",
            vec![
                shop_id.into(),
                recip_hash.as_str().into(),
                item.channel.as_str().into(),
                item.topic_key.trim().into(),
            ],
        )
        .await?
        && !row_bool(&pref_row, "opted_in")?
    {
        return Ok(Some(FailureCode::OptedOut));
    }

    if item.is_marketing && !item.dpdp_marketing_consented {
        return Ok(Some(FailureCode::OptedOut));
    }

    match item.channel {
        OrchestratorChannel::Email
            if rt
                .mail_db
                .query_one_opt(
                    "SELECT id FROM email_suppressions WHERE shop_id = ? AND (LOWER(email) = LOWER(?) OR LOWER(email) = LOWER(?)) LIMIT 1",
                    vec![shop_id.into(), clean_recipient.into(), canonical_target.as_str().into()],
                )
                .await?
                .is_some() =>
        {
            return Ok(Some(FailureCode::HardBounce));
        }
        OrchestratorChannel::Sms | OrchestratorChannel::Whatsapp
            if rt
                .store_db
                .query_one_opt(
                    "SELECT id FROM phone_suppressions WHERE shop_id = ? AND phone_sha256 = ? LIMIT 1",
                    vec![shop_id.into(), recip_hash.as_str().into()],
                )
                .await?
                .is_some() =>
        {
            return Ok(Some(FailureCode::HardBounce));
        }
        _ => {}
    }

    Ok(None)
}

pub async fn evaluate_high_bounce_auto_pause(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    policy: &StoreNotificationPolicyDto,
    now_ms: i64,
) -> Result<bool, EngineError> {
    if !policy.store_email_sending_enabled {
        return Ok(false);
    }
    let window_start = now_ms.saturating_sub(24 * 3_600 * 1_000);
    let res = store_db
        .query_all(
            "SELECT status, failure_code FROM notification_jobs
             WHERE shop_id = ? AND channel = 'EMAIL' AND is_otp = 0 AND created_at_ms >= ?
             ORDER BY created_at_ms DESC LIMIT 100",
            vec![(&ctx.shop_id).into(), window_start.into()],
        )
        .await?;
    let total = i64::try_from(res.rows.len()).unwrap_or(0);
    if total < 10 {
        return Ok(false);
    }
    let bad: i64 = res
        .rows
        .iter()
        .filter(|r| {
            let st = r.get("status").and_then(Value::as_str).unwrap_or("");
            let fc = r.get("failure_code").and_then(Value::as_str).unwrap_or("");
            st == "DEAD_LETTER" || fc == "HARD_BOUNCE" || fc == "COMPLAINT"
        })
        .count() as i64;
    let bps = (bad.saturating_mul(10_000)) / total.max(1);
    if bps < policy.high_bounce_pause_threshold_bps {
        return Ok(false);
    }

    let pause_stmt = SqlStmt::new(
        "UPDATE store_notification_policies
         SET store_email_sending_enabled = 0, email_delivery_mode = ?, version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND version = ? AND store_email_sending_enabled = 1",
        vec![
            EmailDeliveryMode::PlatformOtpOnlySandbox.as_str().into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            policy.version.into(),
        ],
    );
    let pause_res = store_db.exec_batch_atomic(vec![pause_stmt]).await?;
    if pause_res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Ok(false);
    }
    let bell_stmt = build_in_app_alert_stmt(
        &ctx.shop_id,
        "ADMIN",
        "SECURITY_ALERT",
        "Store email sending auto-paused (high bounce/failure rate)",
        &format!(
            "Bounce/failure rate reached {bps} bps ({bad}/{total}) over 24h; store emails reverted to SANDBOX_HELD while Login OTP stays active."
        ),
        &["notification_policy:write"],
        true,
        now_ms,
    )?;
    let event = OutboxMutation::from_event(DomainEvent::NotificationAlertTriggered {
        shop_id: ctx.shop_id.clone(),
        category: "HIGH_BOUNCE_AUTO_PAUSE".into(),
        summary: format!("Paused store email sending at {bps} bps ({bad}/{total})"),
    })?;
    commit_with_outbox(store_db, sink, ctx, vec![bell_stmt], event, now_ms).await?;
    Ok(true)
}
