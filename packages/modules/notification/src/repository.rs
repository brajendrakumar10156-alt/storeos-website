//! Core Notification Repository helpers: D1-safe chunked queries, target/ephemeral sealing (short 15m TTL),
//! atomic status transitions + ephemeral wipe (`ephemeral_secrets_sealed = NULL`), and redacted audit logs.

use crate::decoders_ops::{decode_delivery_log_row, decode_job_row};
use crate::errors::FailureCode;
use crate::models::OrchestratorChannel;
use crate::models_ops::{
    CreateNotificationItemInput, NotificationDeliveryLogDto, NotificationJobDto,
    NotificationJobStatus,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::types::{
    EngineError, InAppNotificationId, NotificationDeliveryLogId, NotificationJobId, RequestContext,
    SecretString, ShopId,
};

pub const EPHEMERAL_SECRET_TTL_MS: i64 = 15 * 60 * 1_000;

pub fn target_secret_aad(shop_id: &ShopId, job_id: &NotificationJobId) -> String {
    format!("notif_target:{}:{}", shop_id.as_str(), job_id.as_str())
}

pub fn ephemeral_secret_aad(shop_id: &ShopId, job_id: &NotificationJobId) -> String {
    format!("notif_ephemeral:{}:{}", shop_id.as_str(), job_id.as_str())
}

pub fn seal_recipient_target(
    master_key: &SecretString,
    shop_id: &ShopId,
    job_id: &NotificationJobId,
    target: &str,
) -> Result<String, EngineError> {
    let aad = target_secret_aad(shop_id, job_id);
    seal_secret_v2(master_key, &aad, &SecretString::new(target))
}

pub fn unseal_recipient_target(
    master_key: &SecretString,
    shop_id: &ShopId,
    job_id: &NotificationJobId,
    sealed: &str,
) -> Result<String, EngineError> {
    let aad = target_secret_aad(shop_id, job_id);
    Ok(unseal_secret_v2(master_key, &aad, sealed)?.expose_secret().to_string())
}

pub fn seal_ephemeral_map(
    master_key: &SecretString,
    shop_id: &ShopId,
    job_id: &NotificationJobId,
    secrets: &BTreeMap<String, SecretString>,
) -> Result<Option<String>, EngineError> {
    if secrets.is_empty() {
        return Ok(None);
    }
    let mut plain_map = Map::new();
    for (k, v) in secrets {
        plain_map.insert(k.clone(), Value::String(v.expose_secret().to_string()));
    }
    let raw = serde_json::to_string(&plain_map).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let aad = ephemeral_secret_aad(shop_id, job_id);
    Ok(Some(seal_secret_v2(master_key, &aad, &SecretString::new(&raw))?))
}

pub fn unseal_ephemeral_map(
    master_key: &SecretString,
    shop_id: &ShopId,
    job_id: &NotificationJobId,
    sealed: Option<&str>,
    expires_at_ms: Option<i64>,
    now_ms: i64,
) -> Result<BTreeMap<String, SecretString>, EngineError> {
    let Some(enc) = sealed.filter(|s| !s.is_empty()) else {
        return Ok(BTreeMap::new());
    };
    let Some(exp) = expires_at_ms else {
        return Err(EngineError::Permanent(
            "Sealed ephemeral secret missing expiry timestamp".into(),
        ));
    };
    if now_ms > exp {
        return Ok(BTreeMap::new());
    }
    let aad = ephemeral_secret_aad(shop_id, job_id);
    let plain = unseal_secret_v2(master_key, &aad, enc)?;
    let parsed: Map<String, Value> = serde_json::from_str(plain.expose_secret())
        .map_err(|e| EngineError::Permanent(format!("Corrupted sealed ephemeral map: {e}")))?;
    let mut out = BTreeMap::new();
    for (k, v) in parsed {
        if let Some(s) = v.as_str() {
            out.insert(k, SecretString::new(s));
        }
    }
    Ok(out)
}

pub async fn find_jobs_by_idempotency_keys(
    db: &dyn SqlStore,
    shop_id: &ShopId,
    keys: &[String],
) -> Result<HashMap<String, NotificationJobDto>, EngineError> {
    let mut out = HashMap::new();
    for chunk in keys.chunks(40) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT * FROM notification_jobs WHERE shop_id = ? AND idempotency_key IN ({placeholders})"
        );
        let mut params: Vec<SqlValue> = Vec::with_capacity(chunk.len() + 1);
        params.push(shop_id.into());
        for k in chunk {
            params.push(k.as_str().into());
        }
        let res = db.query_all(&sql, params).await?;
        for r in &res.rows {
            let dto = decode_job_row(r)?;
            out.insert(dto.idempotency_key.clone(), dto);
        }
    }
    Ok(out)
}

pub async fn fetch_job_by_id(
    db: &dyn SqlStore,
    shop_id: &ShopId,
    job_id: &NotificationJobId,
) -> Result<NotificationJobDto, EngineError> {
    let row = db
        .query_one_opt(
            "SELECT * FROM notification_jobs WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![shop_id.into(), job_id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_jobs".into(),
            id: job_id.as_str().to_string(),
        })?;
    decode_job_row(&row)
}

#[allow(clippy::too_many_arguments)]
pub fn build_insert_job_stmt(
    ctx: &RequestContext,
    job_id: &NotificationJobId,
    idem_key: &str,
    item: &CreateNotificationItemInput,
    recipient_masked: &str,
    tpl_key: &str,
    locale: &str,
    redacted_str: &str,
    target_sealed: &str,
    eph_sealed: Option<&str>,
    eph_exp: Option<i64>,
    status: NotificationJobStatus,
    failure_code: Option<FailureCode>,
    is_byo: bool,
    next_run_at_ms: i64,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO notification_jobs (
            id, shop_id, idempotency_key, rule_id, original_notification_id, event_name, trigger_type, resource_type, resource_id,
            receiver_id, order_group_id, seller_id, channel, lane, topic_key, is_marketing, is_otp,
            ephemeral_secrets_flag, ephemeral_secrets_sealed, ephemeral_expires_at_ms,
            recipient_target_sealed, recipient_masked, template_key, locale_code,
            payload_redacted_json, preferred_provider, status, delivery_rank, failure_code, is_byo,
            attempts, next_run_at_ms, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 1, ?, ?)",
        vec![
            job_id.into(),
            (&ctx.shop_id).into(),
            idem_key.into(),
            item.rule_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            item.original_notification_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            item.trigger_type.as_deref().unwrap_or("direct").into(),
            item.trigger_type.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            item.resource_type.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            item.resource_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            item.receiver_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            item.order_group_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            item.seller_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            item.channel.as_str().into(),
            if item.is_otp { "PLATFORM_OTP" } else { "ORCHESTRATED" }.into(),
            item.topic_key.as_str().into(),
            item.is_marketing.into(),
            item.is_otp.into(),
            item.ephemeral_secrets_flag.into(),
            eph_sealed.map(Into::into).unwrap_or(SqlValue::Null),
            eph_exp.map(Into::into).unwrap_or(SqlValue::Null),
            target_sealed.into(),
            recipient_masked.into(),
            tpl_key.into(),
            locale.into(),
            redacted_str.into(),
            item.preferred_provider.map(|p| p.as_str().into()).unwrap_or(SqlValue::Null),
            status.as_str().into(),
            status.delivery_rank().into(),
            failure_code.map(|c| c.as_str().into()).unwrap_or(SqlValue::Null),
            is_byo.into(),
            next_run_at_ms.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_job_outcome_stmt(
    shop_id: &ShopId,
    job_id: &NotificationJobId,
    expected_version: i64,
    next_status: NotificationJobStatus,
    failure_code: Option<FailureCode>,
    is_byo: bool,
    attempt_inc: i64,
    next_run_at_ms: i64,
    external_id: Option<&str>,
    mailbox_notif_id: Option<&str>,
    wipe_ephemeral: bool,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "UPDATE notification_jobs
         SET status = ?, delivery_rank = ?, failure_code = ?, is_byo = ?,
             attempts = attempts + ?, next_run_at_ms = ?,
             external_id = COALESCE(?, external_id),
             mailbox_notification_id = COALESCE(?, mailbox_notification_id),
             ephemeral_secrets_sealed = CASE WHEN ? THEN NULL ELSE ephemeral_secrets_sealed END,
             ephemeral_expires_at_ms = CASE WHEN ? THEN NULL ELSE ephemeral_expires_at_ms END,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ?",
        vec![
            next_status.as_str().into(),
            next_status.delivery_rank().into(),
            failure_code.map(|c| c.as_str().into()).unwrap_or(SqlValue::Null),
            is_byo.into(),
            attempt_inc.into(),
            next_run_at_ms.into(),
            external_id.map(Into::into).unwrap_or(SqlValue::Null),
            mailbox_notif_id.map(Into::into).unwrap_or(SqlValue::Null),
            wipe_ephemeral.into(),
            wipe_ephemeral.into(),
            now_ms.into(),
            shop_id.into(),
            job_id.into(),
            expected_version.into(),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_delivery_log_stmt(
    shop_id: &ShopId,
    job_id: &NotificationJobId,
    attempt_no: i64,
    channel: OrchestratorChannel,
    provider_handle: &str,
    status: NotificationJobStatus,
    failure_code: Option<FailureCode>,
    external_id: Option<&str>,
    http_status: Option<i64>,
    sms_encoding: Option<&str>,
    sms_segments: Option<i64>,
    payload_redacted_json: &str,
    detail: Option<&str>,
    now_ms: i64,
) -> SqlStmt {
    let log_id = NotificationDeliveryLogId::new();
    SqlStmt::new(
        "INSERT INTO notification_delivery_logs (
            id, shop_id, job_id, attempt_no, channel, provider_handle, status, delivery_rank,
            failure_code, external_id, http_status, sms_encoding, sms_segments,
            payload_redacted_json, detail, created_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&log_id).into(),
            shop_id.into(),
            job_id.into(),
            attempt_no.into(),
            channel.as_str().into(),
            provider_handle.into(),
            status.as_str().into(),
            status.delivery_rank().into(),
            failure_code.map(|c| c.as_str().into()).unwrap_or(SqlValue::Null),
            external_id.map(Into::into).unwrap_or(SqlValue::Null),
            http_status.map(Into::into).unwrap_or(SqlValue::Null),
            sms_encoding.map(Into::into).unwrap_or(SqlValue::Null),
            sms_segments.map(Into::into).unwrap_or(SqlValue::Null),
            payload_redacted_json.into(),
            detail.map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_in_app_alert_stmt(
    shop_id: &ShopId,
    surface: &str,
    category: &str,
    title: &str,
    body: &str,
    required_privileges: &[&str],
    admin_only: bool,
    now_ms: i64,
) -> Result<SqlStmt, EngineError> {
    let id = InAppNotificationId::new();
    let priv_json =
        serde_json::to_string(required_privileges).map_err(|e| EngineError::Permanent(e.to_string()))?;
    Ok(SqlStmt::new(
        "INSERT INTO in_app_notifications (
            id, shop_id, surface, category, title, body, required_privileges_json,
            admin_only, is_failure_group, occurrence_count, is_read, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, 1, 0, ?, ?)",
        vec![
            (&id).into(),
            shop_id.into(),
            surface.into(),
            category.into(),
            title.into(),
            body.into(),
            priv_json.as_str().into(),
            admin_only.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    ))
}

pub async fn list_delivery_logs_for_job(
    db: &dyn SqlStore,
    shop_id: &ShopId,
    job_id: &NotificationJobId,
) -> Result<Vec<NotificationDeliveryLogDto>, EngineError> {
    let res = db
        .query_all(
            "SELECT * FROM notification_delivery_logs
             WHERE shop_id = ? AND job_id = ? ORDER BY attempt_no ASC, created_at_ms ASC LIMIT 50",
            vec![shop_id.into(), job_id.into()],
        )
        .await?;
    res.rows.iter().map(decode_delivery_log_row).collect()
}
