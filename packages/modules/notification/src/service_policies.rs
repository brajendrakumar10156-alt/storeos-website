//! 4-Switch SaaS Cost Control & Option-A BYO Self-Serve Policy Service:
//! - PlatformAdmin ONLY: `platform_otp_enabled`, `store_email_sending_enabled`, `branded_sender_enabled`,
//!   `allow_platform_email_fallback`, OTP caps, priority failover list.
//! - Merchant Owner/Admin: `MerchantByoOnly` / `PlatformOtpOnlySandbox`, BYO SMS/WA toggles, DLT/WA/Quiet Hours.

use crate::decoders::decode_policy_row;
use crate::engine_quiet_hours::parse_timezone_offset_secs;
use crate::inputs::{SetPlatformNotificationPolicyInput, UpdateMerchantPolicyInput};
use crate::models::{EmailDeliveryMode, StoreNotificationPolicyDto};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, RequestContext, ShopId};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_platform, guard_read, OutboxMutation,
};

pub async fn ensure_notification_policy(
    db: &dyn SqlStore,
    shop_id: &ShopId,
    now_ms: i64,
) -> Result<StoreNotificationPolicyDto, EngineError> {
    if let Some(existing) = db
        .query_one_opt(
            "SELECT * FROM store_notification_policies WHERE shop_id = ? LIMIT 1",
            vec![shop_id.into()],
        )
        .await?
    {
        return decode_policy_row(&existing);
    }

    db.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT OR IGNORE INTO store_notification_policies (shop_id, created_at_ms, updated_at_ms)
         VALUES (?, ?, ?)",
        vec![shop_id.into(), now_ms.into(), now_ms.into()],
    )])
    .await?;

    let row = db
        .query_one_opt(
            "SELECT * FROM store_notification_policies WHERE shop_id = ? LIMIT 1",
            vec![shop_id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "store_notification_policies".into(),
            id: shop_id.as_str().to_string(),
        })?;
    decode_policy_row(&row)
}

pub async fn get_policy(
    db: &dyn SqlStore,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<StoreNotificationPolicyDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification_policy", "read")?;
    ensure_notification_policy(db, &ctx.shop_id, now_ms).await
}

pub async fn update_merchant_policy(
    db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpdateMerchantPolicyInput,
    now_ms: i64,
) -> Result<StoreNotificationPolicyDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "notification_policy", "update")?;
    if input.attempt_platform_otp_enabled.is_some()
        || input.attempt_store_email_sending_enabled.is_some()
        || input.attempt_branded_sender_enabled.is_some()
        || input.attempt_allow_platform_email_fallback.is_some()
    {
        return Err(EngineError::Forbidden {
            resource: "notification_policy".into(),
            operation: "platform_switch_mutation_denied".into(),
        });
    }

    let cur = ensure_notification_policy(db, &ctx.shop_id, now_ms).await?;
    let next_mode = input.email_delivery_mode.unwrap_or(cur.email_delivery_mode);
    match next_mode {
        EmailDeliveryMode::PlatformOtpOnlySandbox | EmailDeliveryMode::MerchantByoOnly => {}
        EmailDeliveryMode::PlatformManaged if !cur.store_email_sending_enabled => {
            return Err(EngineError::Forbidden {
                resource: "notification_policy".into(),
                operation: "store_email_sending_locked_by_platform".into(),
            });
        }
        EmailDeliveryMode::ByoPreferredWithPlatformFallback
            if !cur.store_email_sending_enabled || !cur.allow_platform_email_fallback =>
        {
            return Err(EngineError::Forbidden {
                resource: "notification_policy".into(),
                operation: "platform_email_fallback_locked_by_platform".into(),
            });
        }
        _ => {}
    }

    let start_min = input.quiet_hours_start_min.unwrap_or(cur.quiet_hours_start_min);
    let end_min = input.quiet_hours_end_min.unwrap_or(cur.quiet_hours_end_min);
    if !(0..1440).contains(&start_min) || !(0..1440).contains(&end_min) {
        return Err(EngineError::Validation {
            code: "INVALID_QUIET_HOURS_MINUTE",
            message: "Quiet hours start/end minutes must be in 0..1440".into(),
        });
    }
    let tz = input
        .store_timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cur.store_timezone)
        .to_string();
    if tz.len() > 64 || !tz.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b':')) {
        return Err(EngineError::Validation {
            code: "INVALID_TIMEZONE",
            message: "Invalid IANA/UTC timezone identifier".into(),
        });
    }
    let _ = parse_timezone_offset_secs(&tz, now_ms)?;

    let pe_id = match input.dlt_principal_entity_id {
        Some(ref raw) if !raw.trim().is_empty() => {
            let clean = raw.trim();
            if !(10..=30).contains(&clean.len()) || !clean.bytes().all(|b| b.is_ascii_digit()) {
                return Err(EngineError::Validation {
                    code: "INVALID_DLT_PE_ID",
                    message: "DLT Principal Entity ID must be 10..=30 ASCII digits".into(),
                });
            }
            Some(clean.to_string())
        }
        Some(_) => None,
        None => cur.dlt_principal_entity_id,
    };

    let stmt = SqlStmt::new(
        "UPDATE store_notification_policies
         SET email_delivery_mode = ?, byo_sms_enabled = ?, byo_whatsapp_enabled = ?,
             india_dlt_enabled = ?, dlt_principal_entity_id = ?, meta_whatsapp_24h_enforced = ?,
             quiet_hours_enabled = ?, quiet_hours_start_min = ?, quiet_hours_end_min = ?,
             store_timezone = ?, multiseller_dedup_enabled = ?, admin_failure_bell_enabled = ?,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND version = ?",
        vec![
            next_mode.as_str().into(),
            input.byo_sms_enabled.unwrap_or(cur.byo_sms_enabled).into(),
            input.byo_whatsapp_enabled.unwrap_or(cur.byo_whatsapp_enabled).into(),
            input.india_dlt_enabled.unwrap_or(cur.india_dlt_enabled).into(),
            pe_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.meta_whatsapp_24h_enforced.unwrap_or(cur.meta_whatsapp_24h_enforced).into(),
            input.quiet_hours_enabled.unwrap_or(cur.quiet_hours_enabled).into(),
            start_min.into(),
            end_min.into(),
            tz.as_str().into(),
            input.multiseller_dedup_enabled.unwrap_or(cur.multiseller_dedup_enabled).into(),
            input.admin_failure_bell_enabled.unwrap_or(cur.admin_failure_bell_enabled).into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            cur.version.into(),
        ],
    );
    let ev = OutboxMutation::named(
        "notification.policy.merchant_updated",
        json!({ "shop_id": ctx.shop_id.as_str(), "email_mode": next_mode.as_str() }),
    );
    let res = commit_with_outbox(db, sink, ctx, vec![stmt], ev, now_ms).await?;
    if res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent update on notification policy".into(),
        });
    }
    ensure_notification_policy(db, &ctx.shop_id, now_ms).await
}

pub async fn set_platform_notification_policy(
    db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SetPlatformNotificationPolicyInput,
    now_ms: i64,
) -> Result<StoreNotificationPolicyDto, EngineError> {
    guard_platform(ctx, "notification_policy", "update_platform_switches")?;
    let cur = ensure_notification_policy(db, &ctx.shop_id, now_ms).await?;

    let otp_cap = input.platform_otp_daily_cap.unwrap_or(cur.platform_otp_daily_cap).max(1);
    let rec_cap = input.otp_per_recipient_daily_limit.unwrap_or(cur.otp_per_recipient_daily_limit).clamp(1, 100);
    let ip_cap = input.otp_per_ip_10m_limit.unwrap_or(cur.otp_per_ip_10m_limit).clamp(1, 100);
    let bounce_bps = input.high_bounce_pause_threshold_bps.unwrap_or(cur.high_bounce_pause_threshold_bps).clamp(100, 10_000);
    let prio_list = input.platform_email_priority.unwrap_or(cur.platform_email_priority);
    let prio_strs: Vec<&str> = prio_list.iter().map(|p| p.as_str()).collect();
    let prio_json = serde_json::to_string(&prio_strs).map_err(|e| EngineError::Permanent(e.to_string()))?;

    let plat_otp = input.platform_otp_enabled.unwrap_or(cur.platform_otp_enabled);
    let store_email = input.store_email_sending_enabled.unwrap_or(cur.store_email_sending_enabled);
    let branded = input.branded_sender_enabled.unwrap_or(cur.branded_sender_enabled);
    let fallback = input.allow_platform_email_fallback.unwrap_or(cur.allow_platform_email_fallback);
    let mode = input.email_delivery_mode.unwrap_or(cur.email_delivery_mode);

    let stmt = SqlStmt::new(
        "UPDATE store_notification_policies
         SET platform_otp_enabled = ?, store_email_sending_enabled = ?, branded_sender_enabled = ?,
             allow_platform_email_fallback = ?, email_delivery_mode = ?,
             platform_otp_daily_cap = ?, otp_per_recipient_daily_limit = ?, otp_per_ip_10m_limit = ?,
             platform_email_priority_json = ?, high_bounce_pause_threshold_bps = ?,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND version = ?",
        vec![
            plat_otp.into(),
            store_email.into(),
            branded.into(),
            fallback.into(),
            mode.as_str().into(),
            otp_cap.into(),
            rec_cap.into(),
            ip_cap.into(),
            prio_json.as_str().into(),
            bounce_bps.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            cur.version.into(),
        ],
    );
    let event = OutboxMutation::from_event(DomainEvent::NotificationAlertTriggered {
        shop_id: ctx.shop_id.clone(),
        category: "POLICY_PLATFORM_UPDATED".into(),
        summary: format!(
            "otp={plat_otp} store_email={store_email} branded={branded} fallback={fallback}"
        ),
    })?;
    let res = commit_with_outbox(db, sink, ctx, vec![stmt], event, now_ms).await?;
    if res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent platform update on notification policy".into(),
        });
    }
    ensure_notification_policy(db, &ctx.shop_id, now_ms).await
}
