//! Signed Outbound Webhooks (`webhook_endpoints` SSRF-safe + `seal_secret_v2` HMAC `t=...,v1=...`,
//! exponential backoff -> DEAD_LETTER) AND Provider Bounce/Complaint Webhook Auto-Suppression.

use crate::decoders::{decode_webhook_delivery_row, decode_webhook_endpoint_row};
use crate::inputs::{RecordWebhookAttemptInput, RegisterWebhookInput};
use crate::models::{
    NotificationProviderKind, NotificationStatus, WebhookDeliveryDto, WebhookEndpointDto,
};
use crate::providers::traits::{WebhookBounceFeedback, WebhookDisposition};
use serde_json::{json, Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::security::hmac::{compute_hmac_sha256_hex, verify_hmac_sha256_hex};
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{
    Actor, EmailSuppressionId, EngineError, RequestContext, SecretString, ShopId,
    WebhookDeliveryId, WebhookEndpointId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, validate_email_basic,
    OutboxMutation,
};

const WEBHOOK_BACKOFF_SECS: &[i64] = &[30, 120, 600, 3600, 21600, 86400];
pub const MAX_WEBHOOK_ATTEMPTS: i64 = 6;

pub async fn register_webhook_endpoint(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_seal_key: &SecretString,
    input: RegisterWebhookInput,
    now_ms: i64,
) -> Result<WebhookEndpointDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "webhook_endpoint", "create")?;
    let clean_url = validate_public_https_url(&input.target_url)?;
    if input.signing_secret.expose_secret().trim().len() < 12 {
        return Err(EngineError::Validation {
            code: "WEAK_WEBHOOK_SECRET",
            message: "Webhook signing secret must be at least 12 characters".to_string(),
        });
    }
    if input.event_globs.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_EVENT_GLOBS",
            message: "At least one event glob (e.g. '*' or 'order.*') is required".to_string(),
        });
    }
    let id = WebhookEndpointId::new();
    let aad = webhook_secret_aad(&ctx.shop_id, &id);
    let secret_enc = seal_secret_v2(master_seal_key, &aad, &input.signing_secret)?;
    let globs_json = serde_json::to_string(&input.event_globs)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;

    let stmt = SqlStmt::new(
        "INSERT INTO webhook_endpoints (id, shop_id, target_url, event_globs_json, secret_enc, is_enabled, created_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            clean_url.as_str().into(),
            globs_json.into(),
            secret_enc.into(),
            input.is_enabled.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("mailbox.webhook_endpoint.registered", json!({ "id": id.as_str() })),
        now_ms,
    )
    .await?;

    let row = mail_db
        .query_one_opt(
            "SELECT * FROM webhook_endpoints WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "webhook_endpoint".to_string(),
            id: id.as_str().to_string(),
        })?;
    decode_webhook_endpoint_row(&row)
}

pub async fn list_webhook_endpoints(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<WebhookEndpointDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "webhook_endpoint", "read")?;
    let res = mail_db
        .query_all(
            "SELECT * FROM webhook_endpoints WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_webhook_endpoint_row).collect()
}

pub async fn queue_webhook_delivery(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_seal_key: &SecretString,
    event_name: &str,
    payload: Map<String, Value>,
    now_ms: i64,
) -> Result<Vec<WebhookDeliveryDto>, EngineError> {
    if !matches!(ctx.actor, Actor::SystemJob { .. } | Actor::PlatformAdmin { .. }) {
        guard_write(ctx, &ctx.shop_id, "webhook_endpoint", "update")?;
    }
    let clean_ev = require_non_empty(event_name, "INVALID_EVENT_NAME", "event_name", 100)?;
    let rows = mail_db
        .query_all(
            "SELECT * FROM webhook_endpoints WHERE shop_id = ? AND is_enabled = 1 AND deleted_at_ms IS NULL",
            vec![(&ctx.shop_id).into()],
        )
        .await?;

    let payload_json =
        serde_json::to_string(&payload).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let signed_msg = format!("{now_ms}.{payload_json}");

    let mut stmts = Vec::new();
    let mut queued_ids = Vec::new();
    for r in &rows.rows {
        let ep = decode_webhook_endpoint_row(r)?;
        if !matches_any_glob(&ep.event_globs, &clean_ev) {
            continue;
        }
        let enc = r
            .get("secret_enc")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| EngineError::Unauthorized("Missing sealed webhook secret".to_string()))?;
        let aad = webhook_secret_aad(&ctx.shop_id, &ep.id);
        let plain = unseal_secret_v2(master_seal_key, &aad, enc)?;
        let sig_hex =
            compute_hmac_sha256_hex(plain.expose_secret().as_bytes(), signed_msg.as_bytes())?;
        let sig_header = format!("t={now_ms},v1={sig_hex}");
        let did = WebhookDeliveryId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO webhook_deliveries (
                id, shop_id, endpoint_id, event_name, payload_json, signature_header,
                status, http_status, attempts, next_retry_at_ms, last_error, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, 'PENDING', NULL, 0, ?, NULL, ?)",
            vec![
                (&did).into(),
                (&ctx.shop_id).into(),
                (&ep.id).into(),
                clean_ev.as_str().into(),
                payload_json.as_str().into(),
                sig_header.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        queued_ids.push(did);
    }
    if stmts.is_empty() {
        return Ok(Vec::new());
    }
    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "mailbox.webhook.queued",
            json!({ "event_name": clean_ev, "count": queued_ids.len() }),
        ),
        now_ms,
    )
    .await?;

    let mut out = Vec::with_capacity(queued_ids.len());
    for chunk in queued_ids.chunks(80) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
        params.push((&ctx.shop_id).into());
        for did in chunk {
            params.push(did.into());
        }
        let sql = format!(
            "SELECT * FROM webhook_deliveries WHERE shop_id = ? AND id IN ({ph})"
        );
        let rows = mail_db.query_all(&sql, params).await?;
        for r in &rows.rows {
            out.push(decode_webhook_delivery_row(r)?);
        }
    }
    Ok(out)
}

pub async fn record_webhook_attempt(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RecordWebhookAttemptInput,
    now_ms: i64,
) -> Result<WebhookDeliveryDto, EngineError> {
    if !matches!(ctx.actor, Actor::SystemJob { .. } | Actor::PlatformAdmin { .. }) {
        guard_write(ctx, &ctx.shop_id, "webhook_endpoint", "update")?;
    }
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM webhook_deliveries WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&input.delivery_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "webhook_delivery".to_string(),
            id: input.delivery_id.as_str().to_string(),
        })?;
    let cur = decode_webhook_delivery_row(&row)?;
    let ok = input.http_status.is_some_and(|s| (200..300).contains(&s));
    let next_attempts = cur.attempts + 1;
    let (next_status, next_retry_ms) = if ok {
        ("DELIVERED", now_ms)
    } else if next_attempts >= MAX_WEBHOOK_ATTEMPTS {
        ("DEAD_LETTER", now_ms)
    } else {
        let idx = usize::try_from(cur.attempts.max(0)).unwrap_or(0);
        let delay_s = WEBHOOK_BACKOFF_SECS
            .get(idx)
            .copied()
            .unwrap_or(86_400);
        ("RETRYING", now_ms.saturating_add(delay_s.saturating_mul(1000)))
    };

    let stmt = SqlStmt::new(
        "UPDATE webhook_deliveries
         SET status = ?, http_status = ?, attempts = ?, next_retry_at_ms = ?, last_error = ?
         WHERE shop_id = ? AND id = ?",
        vec![
            next_status.into(),
            input.http_status.map(Into::into).unwrap_or(SqlValue::Null),
            next_attempts.into(),
            next_retry_ms.into(),
            input.error_message.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            (&ctx.shop_id).into(),
            (&cur.id).into(),
        ],
    );
    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "mailbox.webhook.attempt_recorded",
            json!({ "delivery_id": cur.id.as_str(), "status": next_status }),
        ),
        now_ms,
    )
    .await?;

    let updated = mail_db
        .query_one_opt(
            "SELECT * FROM webhook_deliveries WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&cur.id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "webhook_delivery".to_string(),
            id: cur.id.as_str().to_string(),
        })?;
    decode_webhook_delivery_row(&updated)
}

#[allow(clippy::too_many_arguments)]
pub async fn process_provider_feedback_webhook(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    provider: NotificationProviderKind,
    payload: &Value,
    expected_hmac_secret: Option<&SecretString>,
    signed_bytes_and_hex: Option<(&[u8], &str)>,
    now_ms: i64,
) -> Result<WebhookBounceFeedback, EngineError> {
    if !matches!(
        ctx.actor,
        Actor::WebhookVerifier { .. } | Actor::PlatformAdmin { .. }
    ) {
        return Err(EngineError::Forbidden {
            resource: "mailbox_webhook".to_string(),
            operation: "verifier_required".to_string(),
        });
    }
    match (expected_hmac_secret, signed_bytes_and_hex) {
        (Some(sec), Some((bytes, hex_sig))) => {
            verify_hmac_sha256_hex(sec.expose_secret().as_bytes(), bytes, hex_sig)?;
        }
        (Some(_), None) => {
            return Err(EngineError::Unauthorized(
                "Missing signed webhook bytes or HMAC hex signature".to_string(),
            ));
        }
        (None, _) => {}
    }

    let feedback = parse_provider_webhook_feedback(provider, payload);
    let mut stmts = Vec::new();
    if let Some(ref ext_id) = feedback.external_id {
        let next_status = match feedback.disposition {
            WebhookDisposition::Delivered | WebhookDisposition::Read => {
                Some(NotificationStatus::Success)
            }
            WebhookDisposition::HardBounce | WebhookDisposition::Complaint => {
                Some(NotificationStatus::Suppressed)
            }
            WebhookDisposition::SoftBounce => Some(NotificationStatus::Failed),
            WebhookDisposition::Sent
            | WebhookDisposition::InboundReceived
            | WebhookDisposition::Ignored => None,
        };
        if let Some(st) = next_status {
            stmts.push(SqlStmt::new(
                "UPDATE notifications SET status = ?, error_message = ? WHERE shop_id = ? AND external_id = ?",
                vec![
                    st.as_str().into(),
                    feedback.detail.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    (&ctx.shop_id).into(),
                    ext_id.as_str().into(),
                ],
            ));
        }
    }
    if let (Some(reason), Some(raw_email)) = (feedback.suppression_reason, &feedback.email)
        && let Ok(clean_email) = validate_email_basic(raw_email, "INVALID_EMAIL")
    {
        stmts.push(SqlStmt::new(
            "INSERT OR IGNORE INTO email_suppressions (id, shop_id, email, reason, source_provider, detail, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                EmailSuppressionId::new().into(),
                (&ctx.shop_id).into(),
                clean_email.into(),
                reason.as_str().into(),
                provider.as_str().into(),
                feedback.detail.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
            ],
        ));
    }

    if !stmts.is_empty() {
        commit_with_outbox(
            mail_db,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "mailbox.provider_feedback",
                json!({ "provider": provider.as_str(), "disposition": feedback.disposition }),
            ),
            now_ms,
        )
        .await?;
    }
    Ok(feedback)
}

pub use crate::providers::parse_provider_webhook_feedback;

pub fn webhook_secret_aad(shop_id: &ShopId, endpoint_id: &WebhookEndpointId) -> String {
    format!("webhook:{}:{}", shop_id.as_str(), endpoint_id.as_str())
}

fn matches_any_glob(globs: &[String], event_name: &str) -> bool {
    let is_cred = is_credential_event(event_name);
    matches_any_glob_safe(globs, event_name, is_cred)
}

pub fn is_credential_event(event_name: &str) -> bool {
    let e = event_name.trim().to_ascii_lowercase();
    e.contains("otp")
        || e.contains("password_reset")
        || e.contains("credential")
        || e.contains("recovery")
        || e.contains("token")
        || e.contains("magic_link")
        || e.contains(".reset")
}

pub fn matches_any_glob_safe(
    globs: &[String],
    event_name: &str,
    is_credential: bool,
) -> bool {
    let clean_ev = event_name.trim();
    globs.iter().any(|g| {
        let pat = g.trim();
        if is_credential {
            return pat.eq_ignore_ascii_case(clean_ev);
        }
        if pat == "*" {
            return true;
        }
        if let Some(prefix) = pat.strip_suffix('*') {
            clean_ev.starts_with(prefix)
        } else {
            clean_ev == pat
        }
    })
}
