//! StoreOS V2 `create_notifications` Batch Orchestrator with Lock-Safe Idempotency,
//! Short-TTL Ephemeral Secret Sealing & Wipe, Quiet Hours Deferral & 4-Switch Authority.

use crate::engine_quiet_hours::{compute_quiet_hours_deferral, parse_timezone_offset_secs};
use crate::errors::FailureCode;
use crate::models::{OrchestratorChannel, StoreNotificationPolicyDto};
use crate::models_ops::{
    CreateNotificationItemInput, NotificationBatchResult, NotificationJobDto,
    NotificationJobStatus,
};
use crate::repository::{
    build_delivery_log_stmt, build_in_app_alert_stmt, build_insert_job_stmt, build_job_outcome_stmt,
    fetch_job_by_id, find_jobs_by_idempotency_keys, seal_ephemeral_map, seal_recipient_target,
    EPHEMERAL_SECRET_TTL_MS,
};
use crate::repository_ops::check_opt_out_or_suppressed;
use crate::service_bridges_templates::assert_whatsapp_window_or_template;
use crate::service_dispatch_ops::{
    execute_mailbox_attempt, merge_runtime_ephemeral, DispatchAttemptSpec,
};
use crate::service_policies::ensure_notification_policy;
use crate::service_shared::{
    decide_channel_routing, enforce_otp_bot_shield, guard_dispatch_actor, ChannelRouteDecision,
};
use crate::service_shared_dlt::resolve_bridge_and_dlt;
use crate::validators::{redact_sensitive_json, validate_bcp47_locale};
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::security::sanitize::{validate_e164_phone_basic, validate_public_https_url};
use storeos_kernel::types::{Actor, EngineError, NotificationJobId, RequestContext};
use storeos_mailbox::WhatsappTemplatePayload;
use storeos_mod_common::{
    commit_with_outbox, require_non_empty, validate_email_basic, OutboxMutation,
};

pub use crate::service_shared::NotificationRuntimeContext;

pub fn mask_contact(raw: &str) -> String {
    if let Some((local, dom)) = raw.split_once('@') {
        let first = local.chars().next().unwrap_or('*');
        return format!("{first}***@{dom}");
    }
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let keep = digits.len().saturating_sub(4);
    let tail: String = digits.chars().skip(keep).collect();
    format!("****{tail}")
}

pub fn clean_channel_target(channel: OrchestratorChannel, raw: &str) -> Result<String, EngineError> {
    match channel {
        OrchestratorChannel::Email => validate_email_basic(raw, "INVALID_EMAIL"),
        OrchestratorChannel::Sms | OrchestratorChannel::Whatsapp => validate_e164_phone_basic(raw),
        OrchestratorChannel::Webhook => validate_public_https_url(raw),
        _ => require_non_empty(raw, "INVALID_NOTIFICATION_TARGET", "to_recipient", 512),
    }
}

#[allow(clippy::too_many_arguments)]
async fn commit_non_dispatch_outcome(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    retry_prev: Option<&NotificationJobDto>,
    job_id: &NotificationJobId,
    idem_key: &str,
    item: &CreateNotificationItemInput,
    clean_target: &str,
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
    mut extra_stmts: Vec<SqlStmt>,
    event_name: &'static str,
    now_ms: i64,
) -> Result<NotificationJobDto, EngineError> {
    let primary_stmt = if let Some(prev) = retry_prev {
        build_job_outcome_stmt(
            &ctx.shop_id,
            job_id,
            prev.version,
            status,
            failure_code,
            is_byo,
            0,
            next_run_at_ms,
            None,
            None,
            eph_sealed.is_none(),
            now_ms,
        )
    } else {
        let masked = mask_contact(clean_target);
        build_insert_job_stmt(
            ctx,
            job_id,
            idem_key,
            item,
            &masked,
            tpl_key,
            locale,
            redacted_str,
            target_sealed,
            eph_sealed,
            eph_exp,
            status,
            failure_code,
            is_byo,
            next_run_at_ms,
            now_ms,
        )
    };
    let mut stmts = Vec::with_capacity(1 + extra_stmts.len());
    stmts.push(primary_stmt);
    stmts.append(&mut extra_stmts);
    let ev = OutboxMutation::named(event_name, json!({ "job_id": job_id.as_str() }));
    let res = commit_with_outbox(rt.store_db, rt.sink, ctx, stmts, ev, now_ms).await?;
    if retry_prev.is_some() && res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent notification job transition".into(),
        });
    }
    fetch_job_by_id(rt.store_db, &ctx.shop_id, job_id).await
}

pub async fn create_notifications(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    items: &[CreateNotificationItemInput],
    now_ms: i64,
) -> Result<NotificationBatchResult, EngineError> {
    if items.is_empty() {
        return Ok(NotificationBatchResult { items: Vec::new() });
    }
    for item in items {
        guard_dispatch_actor(ctx, item)?;
    }

    let keys: Vec<String> = items.iter().map(|i| i.idempotency_key.trim().to_string()).collect();
    let existing_map = find_jobs_by_idempotency_keys(rt.store_db, &ctx.shop_id, &keys).await?;

    let mut result_items: Vec<NotificationJobDto> = Vec::with_capacity(items.len());
    for item in items {
        let idem_key = require_non_empty(&item.idempotency_key, "INVALID_IDEMPOTENCY", "idempotency_key", 120)?;
        if let Some(prev) = existing_map.get(&idem_key) {
            if prev.status != NotificationJobStatus::FailedRetryable {
                result_items.push(prev.clone());
                continue;
            }
            if prev.attempts >= prev.max_attempts {
                let dl = build_job_outcome_stmt(
                    &ctx.shop_id,
                    &prev.id,
                    prev.version,
                    NotificationJobStatus::DeadLetter,
                    prev.failure_code.or(Some(FailureCode::Provider5xx)),
                    prev.is_byo,
                    0,
                    now_ms,
                    None,
                    None,
                    true,
                    now_ms,
                );
                let ev = OutboxMutation::named(
                    "notification.max_retries_exceeded",
                    json!({ "job_id": prev.id.as_str() }),
                );
                commit_with_outbox(rt.store_db, rt.sink, ctx, vec![dl], ev, now_ms).await?;
                result_items.push(fetch_job_by_id(rt.store_db, &ctx.shop_id, &prev.id).await?);
                continue;
            }
        }
        let policy = ensure_notification_policy(rt.store_db, &ctx.shop_id, now_ms).await?;
        let job_dto = process_single_item(
            rt,
            ctx,
            &policy,
            item,
            &idem_key,
            existing_map.get(&idem_key),
            now_ms,
        )
        .await?;
        result_items.push(job_dto);
    }
    Ok(NotificationBatchResult { items: result_items })
}

async fn process_single_item(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    policy: &StoreNotificationPolicyDto,
    item: &CreateNotificationItemInput,
    idem_key: &str,
    retry_prev: Option<&NotificationJobDto>,
    now_ms: i64,
) -> Result<NotificationJobDto, EngineError> {
    if item.channel == OrchestratorChannel::WebPush {
        return Err(EngineError::Validation {
            code: "WEBPUSH_DIRECT_DISPATCH_UNSUPPORTED",
            message: "WebPush subscriptions must be dispatched via web-push service".into(),
        });
    }
    let clean_target = clean_channel_target(item.channel, &item.to_recipient)?;
    let locale = validate_bcp47_locale(item.locale_code.as_deref())?;
    let tpl_key = require_non_empty(&item.template_key, "INVALID_TEMPLATE_KEY", "template_key", 80)?;
    let tz = item
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&policy.store_timezone);
    let _ = parse_timezone_offset_secs(tz, now_ms)?;

    let redacted_val = redact_sensitive_json(&item.data, item.ephemeral_secrets_flag);
    let redacted_str =
        serde_json::to_string(&redacted_val).map_err(|e| EngineError::Permanent(e.to_string()))?;

    let job_id = retry_prev.map_or_else(NotificationJobId::new, |p| p.id.clone());
    let target_sealed = seal_recipient_target(rt.master_seal_key, &ctx.shop_id, &job_id, &clean_target)?;

    if matches!(item.channel, OrchestratorChannel::InApp | OrchestratorChannel::SellerFeed) {
        let surface = if item.channel == OrchestratorChannel::SellerFeed { "SELLER" } else { "ADMIN" };
        let title = redacted_val.get("title").and_then(Value::as_str).unwrap_or(&tpl_key);
        let body = redacted_val.get("body").and_then(Value::as_str).unwrap_or("");
        let bell_stmt = build_in_app_alert_stmt(&ctx.shop_id, surface, "NOTIFICATION", title, body, &[], false, now_ms)?;
        let log_stmt = build_delivery_log_stmt(
            &ctx.shop_id,
            &job_id,
            retry_prev.map_or(1, |p| p.attempts + 1),
            item.channel,
            "IN_APP_BELL",
            NotificationJobStatus::Delivered,
            None,
            None,
            Some(200),
            None,
            None,
            &redacted_str,
            Some("Recorded to bell feed"),
            now_ms,
        );
        return commit_non_dispatch_outcome(
            rt, ctx, retry_prev, &job_id, idem_key, item, &clean_target, &tpl_key, &locale,
            &redacted_str, &target_sealed, None, None, NotificationJobStatus::Delivered,
            None, true, now_ms, vec![bell_stmt, log_stmt], "notification.in_app.recorded", now_ms,
        ).await;
    }

    if let Some(sup_reason) = check_opt_out_or_suppressed(rt, &ctx.shop_id, &clean_target, item).await? {
        let log = build_delivery_log_stmt(
            &ctx.shop_id, &job_id, 0, item.channel, "POLICY_SUPPRESSION", NotificationJobStatus::Suppressed,
            Some(sup_reason), None, None, None, None, &redacted_str, Some("Opted out or bounced"), now_ms,
        );
        return commit_non_dispatch_outcome(
            rt, ctx, retry_prev, &job_id, idem_key, item, &clean_target, &tpl_key, &locale,
            &redacted_str, &target_sealed, None, None, NotificationJobStatus::Suppressed,
            Some(sup_reason), false, now_ms, vec![log], "notification.suppressed", now_ms,
        ).await;
    }

    let (mailbox_lane, strict_byo_only, allow_custom_from, resolved_preferred_provider) =
        match decide_channel_routing(rt, &ctx.shop_id, policy, item).await? {
            ChannelRouteDecision::HoldSandbox => {
                let bell = build_in_app_alert_stmt(
                    &ctx.shop_id, "ADMIN", "SANDBOX_HELD", &format!("Held '{tpl_key}' in sandbox"),
                    "Enable store_email_sending_enabled or BYO provider.", &["notification:read"], false, now_ms,
                )?;
                return commit_non_dispatch_outcome(
                    rt, ctx, retry_prev, &job_id, idem_key, item, &clean_target, &tpl_key, &locale,
                    &redacted_str, &target_sealed, None, None, NotificationJobStatus::SandboxHeld,
                    Some(FailureCode::SandboxHeld), false, now_ms, vec![bell], "notification.sandbox_held", now_ms,
                ).await;
            }
            ChannelRouteDecision::FailClosed(fc) => {
                return commit_non_dispatch_outcome(
                    rt, ctx, retry_prev, &job_id, idem_key, item, &clean_target, &tpl_key, &locale,
                    &redacted_str, &target_sealed, None, None, NotificationJobStatus::DeadLetter,
                    Some(fc), true, now_ms, Vec::new(), "notification.dead_letter", now_ms,
                ).await;
            }
            ChannelRouteDecision::Execute {
                mailbox_lane,
                strict_byo_only,
                allow_custom_from,
                resolved_preferred_provider,
            } => (mailbox_lane, strict_byo_only, allow_custom_from, resolved_preferred_provider),
        };

    let wa_template = if item.channel == OrchestratorChannel::Whatsapp {
        match assert_whatsapp_window_or_template(
            rt.store_db, &ctx.shop_id, &clean_target, &tpl_key, policy.meta_whatsapp_24h_enforced, now_ms,
        ).await {
            Ok(opt_tpl) => opt_tpl.map(|t| WhatsappTemplatePayload {
                template_name: t.wa_template_name.unwrap_or_else(|| t.template_key.clone()),
                language_code: t.locale_code.replace('-', "_"),
                components: Vec::new(),
            }),
            Err(_) => {
                return commit_non_dispatch_outcome(
                    rt, ctx, retry_prev, &job_id, idem_key, item, &clean_target, &tpl_key, &locale,
                    &redacted_str, &target_sealed, None, None, NotificationJobStatus::DeadLetter,
                    Some(FailureCode::Whatsapp24hWindowClosed), true, now_ms, Vec::new(), "notification.wa_window_blocked", now_ms,
                ).await;
            }
        }
    } else {
        None
    };

    let runtime_vars = merge_runtime_ephemeral(&item.data, &item.ephemeral_secrets);
    let bridge_res = resolve_bridge_and_dlt(
        rt,
        &ctx.shop_id,
        policy,
        item.channel,
        resolved_preferred_provider,
        item.bridge_id.as_ref(),
        &tpl_key,
        &locale,
        &runtime_vars,
    )
    .await?;

    if item.is_otp && retry_prev.is_none() {
        enforce_otp_bot_shield(rt, ctx, policy, item, &clean_target, strict_byo_only, now_ms).await?;
    }

    let eph_sealed = if item.ephemeral_secrets_flag {
        seal_ephemeral_map(rt.master_seal_key, &ctx.shop_id, &job_id, &item.ephemeral_secrets)?
    } else {
        None
    };
    let eph_exp = eph_sealed.as_ref().map(|_| now_ms.saturating_add(EPHEMERAL_SECRET_TTL_MS));

    let quiet_defer = compute_quiet_hours_deferral(
        now_ms,
        tz,
        policy.quiet_hours_enabled,
        policy.quiet_hours_start_min,
        policy.quiet_hours_end_min,
        item.is_marketing && !item.is_otp,
    )?;
    let delayed_ms = item.delay_until_ms.filter(|t| *t > now_ms);
    let defer_until_ms = match (quiet_defer, delayed_ms) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if let Some(next_open_ms) = defer_until_ms {
        return commit_non_dispatch_outcome(
            rt, ctx, retry_prev, &job_id, idem_key, item, &clean_target, &tpl_key, &locale,
            &redacted_str, &target_sealed, eph_sealed.as_deref(), eph_exp, NotificationJobStatus::DeferredQuiet,
            None, strict_byo_only, next_open_ms, Vec::new(), "notification.deferred_quiet", now_ms,
        ).await;
    }

    let (cur_ver, next_attempt, max_attempts) = if let Some(prev) = retry_prev {
        (prev.version, prev.attempts + 1, prev.max_attempts)
    } else {
        let masked = mask_contact(&clean_target);
        let ins_stmt = build_insert_job_stmt(
            ctx, &job_id, idem_key, item, &masked, &tpl_key, &locale, &redacted_str,
            &target_sealed, eph_sealed.as_deref(), eph_exp, NotificationJobStatus::Pending,
            None, strict_byo_only, now_ms, now_ms,
        );
        let _: Vec<_> = SqlStore::exec_batch_atomic(rt.store_db, vec![ins_stmt]).await?;
        (1_i64, 1_i64, 4_i64)
    };

    execute_mailbox_attempt(
        rt,
        ctx,
        policy,
        DispatchAttemptSpec {
            job_id: &job_id,
            job_version: cur_ver,
            attempt_no: next_attempt,
            max_attempts,
            idempotency_key: idem_key,
            clean_target: &clean_target,
            channel: item.channel,
            template_key: &tpl_key,
            locale_code: &locale,
            runtime_vars,
            ephemeral_secrets: &item.ephemeral_secrets,
            redacted_str: &redacted_str,
            is_otp: item.is_otp,
            ephemeral_flag: item.ephemeral_secrets_flag,
            block_pre_rendered_override: matches!(ctx.actor, Actor::PublishableStorefront { .. }),
            preferred_provider: resolved_preferred_provider,
            bridge_res,
            wa_template,
            mailbox_lane,
            strict_byo_only,
            allow_custom_from,
            from_email_override: item.from_email_override.clone(),
            from_name_override: item.from_name_override.clone(),
            extra_headers: Vec::new(),
        },
        now_ms,
    )
    .await?;

    fetch_job_by_id(rt.store_db, &ctx.shop_id, &job_id).await
}
