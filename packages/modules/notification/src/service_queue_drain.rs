//! Durable Queue Drainer with Quiet Hours Respect, Ephemeral TTL Check,
//! Multi-Provider Failover Routes & `InMemorySemianBreaker` (`service_queue_drain.rs`).

use crate::decoders::decode_route_row;
use crate::decoders_ops::decode_job_row;
use crate::engine_quiet_hours::compute_quiet_hours_deferral;
use crate::errors::FailureCode;
use crate::models::OrchestratorChannel;
use crate::models_ops::{NotificationJobDto, NotificationJobStatus};
use crate::repository::{
    build_job_outcome_stmt, fetch_job_by_id, unseal_ephemeral_map, unseal_recipient_target,
};
use crate::service_bridges_templates::assert_whatsapp_window_or_template;
use crate::service_dispatch_ops::{execute_mailbox_attempt, merge_runtime_ephemeral, DispatchAttemptSpec};
use crate::service_policies::ensure_notification_policy;
use crate::service_queue_dlr::upsert_failure_group_bell;
use crate::service_shared::{decide_channel_routing, ChannelRouteDecision, NotificationRuntimeContext};
use crate::service_shared_dlt::resolve_bridge_and_dlt;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::types::{Actor, EngineError, RequestContext};
use storeos_mailbox::{NotificationProviderKind, WhatsappTemplatePayload};
use storeos_mod_common::{commit_with_outbox, guard_write, row_bool, row_opt_i64, row_opt_str, OutboxMutation};

async fn update_route_health(
    store_db: &dyn SqlStore,
    shop_id: &storeos_kernel::types::ShopId,
    route_id: &storeos_kernel::types::NotificationProviderRouteId,
    healthy: bool,
    now_ms: i64,
) -> Result<(), EngineError> {
    let stmt = if healthy {
        SqlStmt::new(
            "UPDATE notification_provider_routes
             SET breaker_state = 'CLOSED', failure_streak = 0, cooldown_until_ms = NULL, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![now_ms.into(), shop_id.into(), route_id.into()],
        )
    } else {
        SqlStmt::new(
            "UPDATE notification_provider_routes
             SET breaker_state = 'OPEN', failure_streak = failure_streak + 1, cooldown_until_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![now_ms.saturating_add(60_000).into(), now_ms.into(), shop_id.into(), route_id.into()],
        )
    };
    let _ = store_db.exec_batch_atomic(vec![stmt]).await?;
    Ok(())
}

pub async fn drain_due_notification_jobs(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    breaker: Option<&InMemorySemianBreaker>,
    limit: i64,
    now_ms: i64,
) -> Result<Vec<NotificationJobDto>, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }) {
        guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    }

    let clamp = limit.clamp(1, 100);
    let due_res = rt
        .store_db
        .query_all(
            "SELECT * FROM notification_jobs
             WHERE shop_id = ? AND status IN ('PENDING', 'DEFERRED_QUIET', 'FAILED_RETRYABLE')
               AND next_run_at_ms <= ?
             ORDER BY next_run_at_ms ASC LIMIT ?",
            vec![(&ctx.shop_id).into(), now_ms.into(), clamp.into()],
        )
        .await?;

    let mut processed = Vec::with_capacity(due_res.rows.len());
    let now_secs = u64::try_from(now_ms.max(0) / 1000).unwrap_or(0);

    for row in &due_res.rows {
        let mut job = decode_job_row(row)?;
        let policy = ensure_notification_policy(rt.store_db, &ctx.shop_id, now_ms).await?;

        if job.attempts >= job.max_attempts {
            let dl = build_job_outcome_stmt(
                &ctx.shop_id, &job.id, job.version, NotificationJobStatus::DeadLetter,
                job.failure_code.or(Some(FailureCode::Provider5xx)), job.is_byo, 0, now_ms,
                None, None, true, now_ms,
            );
            let ev = OutboxMutation::named("notification.dead_letter", json!({ "job_id": job.id.as_str() }));
            commit_with_outbox(rt.store_db, rt.sink, ctx, vec![dl], ev, now_ms).await?;
            processed.push(fetch_job_by_id(rt.store_db, &ctx.shop_id, &job.id).await?);
            continue;
        }

        let target_enc = row.get("recipient_target_sealed").and_then(Value::as_str).unwrap_or("");
        let clean_target = unseal_recipient_target(rt.master_seal_key, &ctx.shop_id, &job.id, target_enc)?;
        let eph_flag = row_bool(row, "ephemeral_secrets_flag").unwrap_or(false);
        let eph_enc = row_opt_str(row, "ephemeral_secrets_sealed");
        let eph_exp = row_opt_i64(row, "ephemeral_expires_at_ms");
        let eph_map = if eph_enc.as_deref().is_some_and(|s| !s.is_empty()) {
            let unsealed = unseal_ephemeral_map(
                rt.master_seal_key, &ctx.shop_id, &job.id, eph_enc.as_deref(), eph_exp, now_ms,
            )?;
            if unsealed.is_empty() {
                let expired = build_job_outcome_stmt(
                    &ctx.shop_id, &job.id, job.version, NotificationJobStatus::DeadLetter,
                    Some(FailureCode::UnknownPermanent), job.is_byo, 0, now_ms,
                    None, None, true, now_ms,
                );
                let ev = OutboxMutation::named("notification.ephemeral_expired", json!({ "job_id": job.id.as_str() }));
                commit_with_outbox(rt.store_db, rt.sink, ctx, vec![expired], ev, now_ms).await?;
                processed.push(fetch_job_by_id(rt.store_db, &ctx.shop_id, &job.id).await?);
                continue;
            }
            unsealed
        } else {
            BTreeMap::new()
        };

        if let Some(next_open) = compute_quiet_hours_deferral(
            now_ms, &policy.store_timezone, policy.quiet_hours_enabled,
            policy.quiet_hours_start_min, policy.quiet_hours_end_min, job.is_marketing && !job.is_otp,
        )? {
            let defer = build_job_outcome_stmt(
                &ctx.shop_id, &job.id, job.version, NotificationJobStatus::DeferredQuiet,
                None, job.is_byo, 0, next_open, None, None, false, now_ms,
            );
            let ev = OutboxMutation::named("notification.deferred_quiet", json!({ "job_id": job.id.as_str() }));
            commit_with_outbox(rt.store_db, rt.sink, ctx, vec![defer], ev, now_ms).await?;
            processed.push(fetch_job_by_id(rt.store_db, &ctx.shop_id, &job.id).await?);
            continue;
        }

        let synth_item = crate::models_ops::CreateNotificationItemInput {
            idempotency_key: job.idempotency_key.clone(),
            to_recipient: clean_target.clone(),
            channel: job.channel,
            template_key: job.template_key.clone(),
            locale_code: Some(job.locale_code.clone()),
            timezone: Some(policy.store_timezone.clone()),
            data: row.get("payload_redacted_json").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok()).unwrap_or_default(),
            ephemeral_secrets: eph_map.clone(),
            ephemeral_secrets_flag: eph_flag,
            trigger_type: job.trigger_type.clone(),
            resource_type: job.resource_type.clone(),
            resource_id: job.resource_id.clone(),
            receiver_id: job.receiver_id.clone(),
            order_group_id: job.order_group_id.clone(),
            seller_id: job.seller_id.clone(),
            topic_key: job.topic_key.clone(),
            is_marketing: job.is_marketing,
            is_otp: job.is_otp,
            dpdp_marketing_consented: true,
            preferred_provider: job.preferred_provider,
            bridge_id: None,
            rule_id: job.rule_id.clone(),
            original_notification_id: job.original_notification_id.clone(),
            delay_until_ms: None,
            client_ip_hash: None,
            bot_challenge_verified: false,
            from_email_override: None,
            from_name_override: None,
        };
        let (mailbox_lane, strict_byo_only, allow_custom_from, fallback_prov) =
            match decide_channel_routing(rt, &ctx.shop_id, &policy, &synth_item).await? {
                ChannelRouteDecision::Execute {
                    mailbox_lane, strict_byo_only, allow_custom_from, resolved_preferred_provider,
                } => (mailbox_lane, strict_byo_only, allow_custom_from, resolved_preferred_provider),
                ChannelRouteDecision::HoldSandbox => {
                    let hold = build_job_outcome_stmt(
                        &ctx.shop_id, &job.id, job.version, NotificationJobStatus::SandboxHeld,
                        Some(FailureCode::SandboxHeld), false, 0, now_ms, None, None, true, now_ms,
                    );
                    let ev = OutboxMutation::named("notification.sandbox_held", json!({ "job_id": job.id.as_str() }));
                    commit_with_outbox(rt.store_db, rt.sink, ctx, vec![hold], ev, now_ms).await?;
                    processed.push(fetch_job_by_id(rt.store_db, &ctx.shop_id, &job.id).await?);
                    continue;
                }
                ChannelRouteDecision::FailClosed(fc) => {
                    let dl = build_job_outcome_stmt(
                        &ctx.shop_id, &job.id, job.version, NotificationJobStatus::DeadLetter,
                        Some(fc), true, 0, now_ms, None, None, true, now_ms,
                    );
                    let ev = OutboxMutation::named("notification.dead_letter", json!({ "job_id": job.id.as_str() }));
                    commit_with_outbox(rt.store_db, rt.sink, ctx, vec![dl], ev, now_ms).await?;
                    processed.push(fetch_job_by_id(rt.store_db, &ctx.shop_id, &job.id).await?);
                    continue;
                }
            };

        let routes_res = rt
            .store_db
            .query_all(
                "SELECT * FROM notification_provider_routes
                 WHERE shop_id = ? AND channel = ? AND is_byo = ? AND is_enabled = 1
                   AND deleted_at_ms IS NULL AND (cooldown_until_ms IS NULL OR cooldown_until_ms <= ?)
                 ORDER BY priority_rank ASC, id ASC LIMIT 10",
                vec![(&ctx.shop_id).into(), job.channel.as_str().into(), strict_byo_only.into(), now_ms.into()],
            )
            .await?;

        let mut candidates: Vec<(Option<storeos_kernel::types::NotificationProviderRouteId>, String, Option<NotificationProviderKind>)> = Vec::new();
        for rr in &routes_res.rows {
            let rd = decode_route_row(rr)?;
            let scope = format!("notif_route:{}:{}", ctx.shop_id.as_str(), rd.provider_handle);
            if breaker.is_some_and(|b| b.allow(&scope, now_secs).is_err()) {
                continue;
            }
            candidates.push((Some(rd.id), rd.provider_handle, Some(rd.mailbox_provider)));
        }
        if candidates.is_empty() {
            candidates.push((None, fallback_prov.map(|p| p.as_str().to_string()).unwrap_or_else(|| "DEFAULT".into()), fallback_prov));
        }

        let redacted_str = row_opt_str(row, "payload_redacted_json").unwrap_or_else(|| "{}".into());
        let runtime_vars = merge_runtime_ephemeral(&synth_item.data, &eph_map);
        let wa_tpl = if job.channel == OrchestratorChannel::Whatsapp {
            assert_whatsapp_window_or_template(
                rt.store_db, &ctx.shop_id, &clean_target, &job.template_key, policy.meta_whatsapp_24h_enforced, now_ms,
            ).await.ok().flatten().map(|t| WhatsappTemplatePayload {
                template_name: t.wa_template_name.unwrap_or_else(|| t.template_key.clone()),
                language_code: t.locale_code.replace('-', "_"),
                components: Vec::new(),
            })
        } else {
            None
        };

        for (opt_rid, handle, cand_prov) in candidates {
            let bridge_res = resolve_bridge_and_dlt(
                rt, &ctx.shop_id, &policy, job.channel, cand_prov, None, &job.template_key, &job.locale_code, &runtime_vars,
            ).await?;
            execute_mailbox_attempt(
                rt, ctx, &policy,
                DispatchAttemptSpec {
                    job_id: &job.id,
                    job_version: job.version,
                    attempt_no: job.attempts + 1,
                    max_attempts: job.max_attempts,
                    idempotency_key: &job.idempotency_key,
                    clean_target: &clean_target,
                    channel: job.channel,
                    template_key: &job.template_key,
                    locale_code: &job.locale_code,
                    runtime_vars: runtime_vars.clone(),
                    ephemeral_secrets: &eph_map,
                    redacted_str: &redacted_str,
                    is_otp: job.is_otp,
                    ephemeral_flag: eph_flag,
                    block_pre_rendered_override: false,
                    preferred_provider: cand_prov,
                    bridge_res,
                    wa_template: wa_tpl.clone(),
                    mailbox_lane,
                    strict_byo_only,
                    allow_custom_from,
                    from_email_override: None,
                    from_name_override: None,
                    extra_headers: Vec::new(),
                },
                now_ms,
            ).await?;

            job = fetch_job_by_id(rt.store_db, &ctx.shop_id, &job.id).await?;
            let scope = format!("notif_route:{}:{}", ctx.shop_id.as_str(), handle);
            if job.status == NotificationJobStatus::Sent {
                if let Some(b) = breaker {
                    b.record_success(&scope);
                }
                if let Some(ref rid) = opt_rid {
                    update_route_health(rt.store_db, &ctx.shop_id, rid, true, now_ms).await?;
                }
                break;
            }
            if job.status == NotificationJobStatus::FailedRetryable {
                if let Some(b) = breaker {
                    b.record_failure(&scope, now_secs);
                }
                if let Some(ref rid) = opt_rid {
                    update_route_health(rt.store_db, &ctx.shop_id, rid, false, now_ms).await?;
                }
                if job.attempts < job.max_attempts {
                    continue;
                }
            }
            if job.status == NotificationJobStatus::DeadLetter {
                let _ = upsert_failure_group_bell(
                    rt.store_db, &ctx.shop_id, &policy, job.channel, &handle,
                    job.failure_code.unwrap_or(FailureCode::UnknownPermanent), now_ms,
                ).await;
            }
            break;
        }
        processed.push(job);
    }

    Ok(processed)
}
