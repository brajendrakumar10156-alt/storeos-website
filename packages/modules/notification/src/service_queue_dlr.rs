//! Provider Failover Route Registry, Aggregated Failure Group Bell,
//! Monotonic DLR Webhook Rank Guard & Meta WhatsApp `131026` Fallback (`service_queue_dlr.rs`).

use crate::decoders::decode_route_row;
use crate::errors::FailureCode;
use crate::inputs::UpsertProviderRouteInput;
use crate::models::{NotificationProviderRouteDto, OrchestratorChannel, StoreNotificationPolicyDto};
use crate::models_ops::{CreateNotificationItemInput, NotificationJobDto, NotificationJobStatus};
use crate::repository::fetch_job_by_id;
use crate::repository_ops::evaluate_high_bounce_auto_pause;
use crate::service_dispatch::create_notifications;
use crate::service_policies::ensure_notification_policy;
use crate::service_preferences::{record_phone_suppression, RecordPhoneSuppressionInput};
use crate::service_shared::NotificationRuntimeContext;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    Actor, EngineError, InAppNotificationId, NotificationProviderRouteId, RequestContext,
    SecretString, ShopId,
};
use storeos_mailbox::{MailboxService, NotificationProviderKind, SuppressionReason, WebhookDisposition};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_platform, guard_read, require_non_empty,
    OutboxMutation,
};

pub use crate::service_queue_drain::drain_due_notification_jobs;

pub async fn upsert_provider_route(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertProviderRouteInput,
    now_ms: i64,
) -> Result<NotificationProviderRouteDto, EngineError> {
    if !input.is_byo {
        guard_platform(ctx, "notification_route", "upsert")?;
    } else {
        guard_owner_or_admin(ctx, &ctx.shop_id, "notification_route", "upsert")?;
    }
    let handle = require_non_empty(&input.provider_handle, "INVALID_PROVIDER_HANDLE", "provider_handle", 80)?;
    let id = NotificationProviderRouteId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO notification_provider_routes (
            id, shop_id, channel, provider_handle, mailbox_provider, is_byo, priority_rank,
            is_enabled, rate_per_min_cap, breaker_state, failure_streak, cooldown_until_ms,
            version, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'CLOSED', 0, NULL, 1, ?, NULL)
         ON CONFLICT(shop_id, channel, provider_handle) WHERE deleted_at_ms IS NULL DO UPDATE SET
            mailbox_provider = excluded.mailbox_provider,
            is_byo = excluded.is_byo,
            priority_rank = excluded.priority_rank,
            is_enabled = excluded.is_enabled,
            rate_per_min_cap = excluded.rate_per_min_cap,
            version = notification_provider_routes.version + 1,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            input.channel.as_str().into(),
            handle.as_str().into(),
            input.mailbox_provider.as_str().into(),
            input.is_byo.into(),
            input.priority_rank.into(),
            input.is_enabled.into(),
            input.rate_per_min_cap.max(1).into(),
            now_ms.into(),
        ],
    );
    let ev = OutboxMutation::named(
        "notification.route.upserted",
        json!({ "shop_id": ctx.shop_id.as_str(), "handle": handle }),
    );
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;

    let row = store_db
        .query_one_opt(
            "SELECT * FROM notification_provider_routes
             WHERE shop_id = ? AND channel = ? AND provider_handle = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), input.channel.as_str().into(), handle.as_str().into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_provider_routes".into(),
            id: id.as_str().to_string(),
        })?;
    decode_route_row(&row)
}

pub async fn list_provider_routes(
    store_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<NotificationProviderRouteDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification", "read")?;
    let res = store_db
        .query_all(
            "SELECT * FROM notification_provider_routes
             WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY priority_rank ASC, id ASC LIMIT 100",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_route_row).collect()
}

pub async fn upsert_failure_group_bell(
    store_db: &dyn SqlStore,
    shop_id: &ShopId,
    policy: &StoreNotificationPolicyDto,
    channel: OrchestratorChannel,
    provider_handle: &str,
    fc: FailureCode,
    now_ms: i64,
) -> Result<(), EngineError> {
    if !policy.admin_failure_bell_enabled {
        return Ok(());
    }
    let group_key = format!("FAIL:{}:{}", channel.as_str(), fc.as_str());
    if let Some(existing) = store_db
        .query_one_opt(
            "SELECT id FROM in_app_notifications
             WHERE shop_id = ? AND failure_group_key = ? AND is_failure_group = 1 AND dismissed_at_ms IS NULL LIMIT 1",
            vec![shop_id.into(), group_key.as_str().into()],
        )
        .await?
        && let Some(id_str) = existing.get("id").and_then(Value::as_str)
    {
        store_db
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE in_app_notifications
                 SET occurrence_count = occurrence_count + 1, is_read = 0, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), shop_id.into(), id_str.into()],
            )])
            .await?;
        return Ok(());
    }

    let bell_id = InAppNotificationId::new();
    let title = format!("Delivery failures on {} ({})", channel.as_str(), fc.as_str());
    let body = format!("Provider '{provider_handle}' reported permanent failure ({}).", fc.as_str());
    store_db
        .exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO in_app_notifications (
                id, shop_id, surface, category, title, body, required_privileges_json,
                admin_only, is_failure_group, failure_group_key, occurrence_count, is_read, created_at_ms, updated_at_ms
             ) VALUES (?, ?, 'ADMIN', 'DELIVERY_FAILURE', ?, ?, '[\"notification:read\"]', 0, 1, ?, 1, 0, ?, ?)",
            vec![
                (&bell_id).into(),
                shop_id.into(),
                title.as_str().into(),
                body.as_str().into(),
                group_key.as_str().into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )])
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn ingest_provider_dlr_webhook(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    provider: NotificationProviderKind,
    payload: &Value,
    expected_hmac_secret: Option<&SecretString>,
    signed_bytes_and_hex: Option<(&[u8], &str)>,
    fallback_email: Option<&str>,
    now_ms: i64,
) -> Result<Option<NotificationJobDto>, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(
        ctx.actor,
        Actor::WebhookVerifier { .. } | Actor::PlatformAdmin { .. }
    ) {
        return Err(EngineError::Forbidden {
            resource: "notification_webhook".into(),
            operation: "verifier_required".into(),
        });
    }

    let cleaned_sig_pair = signed_bytes_and_hex.map(|(b, sig)| {
        let stripped = sig.trim().strip_prefix("sha256=").unwrap_or(sig.trim());
        (b, stripped)
    });
    let fb = MailboxService::process_provider_feedback_webhook(
        rt.mail_db,
        rt.sink,
        ctx,
        provider,
        payload,
        expected_hmac_secret,
        cleaned_sig_pair,
        now_ms,
    )
    .await?;

    let (next_status, fc) = match fb.disposition {
        WebhookDisposition::Sent => (NotificationJobStatus::Sent, None),
        WebhookDisposition::Delivered => (NotificationJobStatus::Delivered, None),
        WebhookDisposition::Read => (NotificationJobStatus::Read, None),
        WebhookDisposition::SoftBounce => {
            (NotificationJobStatus::FailedRetryable, Some(FailureCode::Provider5xx))
        }
        WebhookDisposition::HardBounce => {
            (NotificationJobStatus::DeadLetter, Some(FailureCode::HardBounce))
        }
        WebhookDisposition::Complaint => {
            (NotificationJobStatus::Suppressed, Some(FailureCode::Complaint))
        }
        WebhookDisposition::InboundReceived | WebhookDisposition::Ignored => return Ok(None),
    };

    if matches!(
        fb.disposition,
        WebhookDisposition::HardBounce | WebhookDisposition::Complaint
    ) && let Some(ref phone) = fb.phone
    {
        let _ = record_phone_suppression(
            rt.store_db,
            rt.sink,
            ctx,
            RecordPhoneSuppressionInput {
                raw_phone: phone,
                reason: fb.suppression_reason.unwrap_or(SuppressionReason::Bounce),
                source_provider: provider.as_str(),
                detail: fb.detail.as_deref(),
            },
            now_ms,
        )
        .await;
    }

    let Some(ref ext_id) = fb.external_id else {
        return Ok(None);
    };
    let Some(row) = rt
        .store_db
        .query_one_opt(
            "SELECT * FROM notification_jobs WHERE shop_id = ? AND external_id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), ext_id.as_str().into()],
        )
        .await?
    else {
        return Ok(None);
    };
    let job = crate::decoders_ops::decode_job_row(&row)?;
    let next_rank = next_status.delivery_rank();
    if next_rank > job.delivery_rank
        || (next_rank == job.delivery_rank && next_status != job.status)
    {
        let upd = SqlStmt::new(
            "UPDATE notification_jobs
             SET status = ?, delivery_rank = ?, failure_code = COALESCE(?, failure_code),
                 ephemeral_secrets_sealed = CASE WHEN ? IN ('DELIVERED','READ','DEAD_LETTER','SUPPRESSED') THEN NULL ELSE ephemeral_secrets_sealed END,
                 version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND delivery_rank <= ?",
            vec![
                next_status.as_str().into(),
                next_rank.into(),
                fc.map(|c| c.as_str().into()).unwrap_or(SqlValue::Null),
                next_status.as_str().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&job.id).into(),
                next_rank.into(),
            ],
        );
        let ev = OutboxMutation::named(
            "notification.dlr.updated",
            json!({ "job_id": job.id.as_str(), "status": next_status.as_str(), "rank": next_rank }),
        );
        let _ = commit_with_outbox(rt.store_db, rt.sink, ctx, vec![upd], ev, now_ms).await?;
    }

    let policy = ensure_notification_policy(rt.store_db, &ctx.shop_id, now_ms).await?;
    if matches!(
        fb.disposition,
        WebhookDisposition::HardBounce | WebhookDisposition::Complaint
    ) {
        let _ = evaluate_high_bounce_auto_pause(rt.store_db, rt.sink, ctx, &policy, now_ms).await?;
    }

    if provider == NotificationProviderKind::MetaWhatsapp
        && fb.error_code.as_deref() == Some("131026")
        && let Some(email) = fallback_email.map(str::trim).filter(|s| !s.is_empty())
    {
        let sys_ctx = RequestContext::try_new(
            ctx.shop_id.clone(),
            Actor::SystemJob {
                shop_id: Some(ctx.shop_id.clone()),
                job_name: "dlr_wa_131026_fallback".to_string(),
            },
            ctx.default_currency,
            ctx.subscription,
        )?;
        let _ = create_notifications(
            rt,
            &sys_ctx,
            &[CreateNotificationItemInput {
                idempotency_key: format!("wa131026-fb:{}", job.id.as_str()),
                to_recipient: email.to_string(),
                channel: OrchestratorChannel::Email,
                template_key: job.template_key.clone(),
                locale_code: Some(job.locale_code.clone()),
                timezone: None,
                data: Map::from_iter([("order_number".into(), json!("Fallback")), ("total_display".into(), json!(""))]),
                ephemeral_secrets: BTreeMap::new(),
                ephemeral_secrets_flag: false,
                trigger_type: Some("whatsapp.fallback_131026".into()),
                resource_type: job.resource_type.clone(),
                resource_id: job.resource_id.clone(),
                receiver_id: job.receiver_id.clone(),
                order_group_id: job.order_group_id.clone(),
                seller_id: job.seller_id.clone(),
                topic_key: job.topic_key.clone(),
                is_marketing: job.is_marketing,
                is_otp: false,
                dpdp_marketing_consented: !job.is_marketing,
                preferred_provider: None,
                bridge_id: None,
                rule_id: job.rule_id.clone(),
                original_notification_id: Some(job.id.clone()),
                delay_until_ms: None,
                client_ip_hash: Some("dlr_131026".into()),
                bot_challenge_verified: false,
                from_email_override: None,
                from_name_override: None,
            }],
            now_ms,
        )
        .await?;
    }

    fetch_job_by_id(rt.store_db, &ctx.shop_id, &job.id).await.map(Some)
}
