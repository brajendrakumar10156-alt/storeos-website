//! Role-Filtered Admin Digests with Inactivity Auto-Backoff (`service_digests.rs`).

use crate::decoders_ops::decode_digest_row;
use crate::engine_quiet_hours::parse_timezone_offset_secs;
use crate::inputs::UpsertDigestScheduleInput;
use crate::models::OrchestratorChannel;
use crate::models_ops::{
    CreateNotificationItemInput, DigestCadence, DigestDataProvider, DigestMetricsSnapshot,
    NotificationDigestScheduleDto, NotificationJobDto,
};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::types::{
    Actor, EngineError, NotificationDigestId, RequestContext, SecretString, ShopId, UserId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, require_non_empty, row_str, validate_email_basic,
    OutboxMutation,
};

fn cadence_ms(cadence: DigestCadence) -> i64 {
    match cadence {
        DigestCadence::Daily => 86_400_000,
        DigestCadence::Weekly => 7 * 86_400_000,
        DigestCadence::Monthly => 30 * 86_400_000,
        DigestCadence::Quarterly => 90 * 86_400_000,
    }
}

fn digest_email_aad(shop_id: &ShopId, user_id: &str) -> String {
    format!("digest_email:{}:{user_id}", shop_id.as_str())
}

pub async fn upsert_digest_schedule(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_seal_key: &SecretString,
    input: UpsertDigestScheduleInput,
    now_ms: i64,
) -> Result<NotificationDigestScheduleDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    let email = validate_email_basic(&input.recipient_email, "INVALID_EMAIL")?;
    let tz = require_non_empty(&input.timezone, "INVALID_TIMEZONE", "timezone", 64)?;
    let _ = parse_timezone_offset_secs(&tz, now_ms)?;
    let perms_json = serde_json::to_string(&input.recipient_role_permissions)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let aad = digest_email_aad(&ctx.shop_id, input.recipient_user_id.as_str());
    let email_sealed = seal_secret_v2(master_seal_key, &aad, &SecretString::new(&email))?;
    let next_run = now_ms.saturating_add(cadence_ms(input.cadence));
    let id = NotificationDigestId::new();

    let stmt = SqlStmt::new(
        "INSERT INTO notification_digest_schedules (
            id, shop_id, recipient_user_id, recipient_email_sealed, recipient_role_permissions_json,
            cadence, timezone, is_enabled, auto_backed_off, last_active_at_ms, last_sent_at_ms,
            next_run_at_ms, version, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, NULL, ?, 1, ?)
         ON CONFLICT(shop_id, recipient_user_id) DO UPDATE SET
            recipient_email_sealed = excluded.recipient_email_sealed,
            recipient_role_permissions_json = excluded.recipient_role_permissions_json,
            cadence = excluded.cadence,
            timezone = excluded.timezone,
            is_enabled = excluded.is_enabled,
            auto_backed_off = 0,
            last_active_at_ms = excluded.last_active_at_ms,
            next_run_at_ms = excluded.next_run_at_ms,
            version = notification_digest_schedules.version + 1,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            input.recipient_user_id.as_str().into(),
            email_sealed.as_str().into(),
            perms_json.as_str().into(),
            input.cadence.as_str().into(),
            tz.as_str().into(),
            input.is_enabled.into(),
            now_ms.into(),
            next_run.into(),
            now_ms.into(),
        ],
    );
    let ev = OutboxMutation::named(
        "notification.digest.upserted",
        json!({ "user_id": input.recipient_user_id.as_str() }),
    );
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;

    let row = store_db
        .query_one_opt(
            "SELECT * FROM notification_digest_schedules WHERE shop_id = ? AND recipient_user_id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), input.recipient_user_id.as_str().into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_digest_schedules".into(),
            id: id.as_str().to_string(),
        })?;
    decode_digest_row(&row)
}

pub async fn record_digest_user_activity(
    store_db: &dyn SqlStore,
    ctx: &RequestContext,
    user_id: &UserId,
    now_ms: i64,
) -> Result<(), EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    let _ = store_db
        .exec_batch_atomic(vec![SqlStmt::new(
            "UPDATE notification_digest_schedules
             SET last_active_at_ms = ?, auto_backed_off = 0, is_enabled = 1, updated_at_ms = ?
             WHERE shop_id = ? AND recipient_user_id = ?",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), user_id.as_str().into()],
        )])
        .await?;
    Ok(())
}

fn format_rbac_digest_text(perms: &[String], snap: &DigestMetricsSnapshot) -> String {
    let has = |p: &str| perms.iter().any(|x| x == p || x == "*");
    let mut lines = vec!["StoreOS Daily Operations Summary".to_string()];
    if has("orders:read") {
        lines.push(format!("- Orders placed: {}", snap.orders_count));
    }
    if has("analytics:read")
        && let Some(ref rev) = snap.gross_revenue_display
    {
        lines.push(format!("- Gross Revenue: {rev}"));
    }
    if has("fulfillment:read") {
        lines.push(format!("- Pending fulfillments: {}", snap.pending_fulfillments));
    }
    if has("disputes:read") {
        lines.push(format!("- Open disputes: {}", snap.open_disputes));
    }
    if has("inventory:read") {
        lines.push(format!("- Low-stock SKUs: {}", snap.low_stock_skus));
    }
    lines.join("\n")
}

pub async fn run_due_digests(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    data_provider: &dyn DigestDataProvider,
    inactivity_cutoff_ms: i64,
    now_ms: i64,
) -> Result<Vec<NotificationJobDto>, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }) {
        guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    }
    let res = rt
        .store_db
        .query_all(
            "SELECT * FROM notification_digest_schedules
             WHERE shop_id = ? AND is_enabled = 1 AND auto_backed_off = 0 AND next_run_at_ms <= ?
             ORDER BY next_run_at_ms ASC LIMIT 100",
            vec![(&ctx.shop_id).into(), now_ms.into()],
        )
        .await?;
    let mut dispatched = Vec::new();

    for r in &res.rows {
        let sched = decode_digest_row(r)?;
        if now_ms.saturating_sub(sched.last_active_at_ms) >= inactivity_cutoff_ms.max(86_400_000) {
            let _ = rt
                .store_db
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE notification_digest_schedules SET auto_backed_off = 1, is_enabled = 0, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&sched.id).into()],
                )])
                .await?;
            continue;
        }
        let email_enc = row_str(r, "recipient_email_sealed")?;
        let aad = digest_email_aad(&ctx.shop_id, &sched.recipient_user_id);
        let email = unseal_secret_v2(rt.master_seal_key, &aad, &email_enc)?
            .expose_secret()
            .to_string();
        let since_ms = sched
            .last_sent_at_ms
            .unwrap_or_else(|| now_ms.saturating_sub(cadence_ms(sched.cadence)));
        let snap = data_provider
            .fetch_shop_digest_metrics(&ctx.shop_id, since_ms, now_ms)
            .await?;
        let text_body = format_rbac_digest_text(&sched.recipient_role_permissions, &snap);

        let batch = create_notifications(
            rt,
            ctx,
            &[CreateNotificationItemInput {
                idempotency_key: format!("digest:{}:{}", sched.id.as_str(), now_ms / 60_000),
                to_recipient: email,
                channel: OrchestratorChannel::Email,
                template_key: "admin_digest".into(),
                locale_code: Some("en-IN".into()),
                timezone: Some(sched.timezone.clone()),
                data: Map::from_iter([
                    ("subject".into(), json!("StoreOS Summary Digest")),
                    ("text".into(), json!(text_body)),
                    ("html".into(), json!(format!("<pre>{text_body}</pre>"))),
                ]),
                ephemeral_secrets: BTreeMap::new(),
                ephemeral_secrets_flag: false,
                trigger_type: Some("digest.scheduled".into()),
                resource_type: Some("digest".into()),
                resource_id: Some(sched.id.as_str().to_string()),
                receiver_id: Some(sched.recipient_user_id.clone()),
                order_group_id: None,
                seller_id: None,
                topic_key: "admin_digest".into(),
                is_marketing: false,
                is_otp: false,
                dpdp_marketing_consented: true,
                preferred_provider: None,
                bridge_id: None,
                rule_id: None,
                original_notification_id: None,
                delay_until_ms: None,
                client_ip_hash: None,
                bot_challenge_verified: false,
                from_email_override: None,
                from_name_override: None,
            }],
            now_ms,
        )
        .await?;
        let next_run = now_ms.saturating_add(cadence_ms(sched.cadence));
        let _ = rt
            .store_db
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE notification_digest_schedules SET last_sent_at_ms = ?, next_run_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), next_run.into(), now_ms.into(), (&ctx.shop_id).into(), (&sched.id).into()],
            )])
            .await?;
        dispatched.extend(batch.items);
    }
    Ok(dispatched)
}
