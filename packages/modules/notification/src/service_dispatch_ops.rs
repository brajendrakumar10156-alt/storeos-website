//! Shared Mailbox Execution & Persistence helper (reused by immediate fast-path and durable queue drain).

use crate::engine_sms_dlt::analyze_sms_segments;
use crate::errors::FailureCode;
use crate::models::{OrchestratorChannel, StoreNotificationPolicyDto};
use crate::models_ops::{NotificationJobStatus, SmsEncoding};
use crate::repository::{build_delivery_log_stmt, build_job_outcome_stmt};
use crate::repository_ops::evaluate_high_bounce_auto_pause;
use crate::service_queue_dlr::upsert_failure_group_bell;
use crate::service_shared::{classify_delivery_failure, NotificationRuntimeContext};
use crate::service_shared_dlt::ResolvedBridgeAndDlt;
use crate::validators::scrub_log_detail;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use storeos_kernel::types::{EngineError, NotificationJobId, RequestContext, SecretString};
use storeos_mailbox::{
    DispatchOrchestratedInput, DispatchTransactionalInput, MailboxService, NotificationLane,
    NotificationProviderKind, NotificationStatus, WhatsappTemplatePayload,
};
use storeos_mod_common::{commit_with_outbox, OutboxMutation};

pub struct DispatchAttemptSpec<'a> {
    pub job_id: &'a NotificationJobId,
    pub job_version: i64,
    pub attempt_no: i64,
    pub max_attempts: i64,
    pub idempotency_key: &'a str,
    pub clean_target: &'a str,
    pub channel: OrchestratorChannel,
    pub template_key: &'a str,
    pub locale_code: &'a str,
    pub runtime_vars: Map<String, Value>,
    pub ephemeral_secrets: &'a BTreeMap<String, SecretString>,
    pub redacted_str: &'a str,
    pub is_otp: bool,
    pub ephemeral_flag: bool,
    pub block_pre_rendered_override: bool,
    pub preferred_provider: Option<NotificationProviderKind>,
    pub bridge_res: ResolvedBridgeAndDlt,
    pub wa_template: Option<WhatsappTemplatePayload>,
    pub mailbox_lane: NotificationLane,
    pub strict_byo_only: bool,
    pub allow_custom_from: bool,
    pub from_email_override: Option<String>,
    pub from_name_override: Option<String>,
    pub extra_headers: Vec<(String, String)>,
}

fn parse_provider_http_status(msg: Option<&str>) -> Option<i64> {
    let raw = msg?.trim();
    raw.strip_prefix("Provider HTTP ")
        .and_then(|s| s.split_whitespace().next())
        .and_then(|num| num.parse::<i64>().ok())
}

fn classify_provider_http_failure(http_code: Option<i64>) -> (NotificationJobStatus, FailureCode, bool) {
    match http_code {
        Some(429) => (NotificationJobStatus::FailedRetryable, FailureCode::RateLimited, false),
        Some(408) | Some(500..=599) | None => {
            (NotificationJobStatus::FailedRetryable, FailureCode::Provider5xx, false)
        }
        Some(400..=499) => (NotificationJobStatus::DeadLetter, FailureCode::UnknownPermanent, true),
        _ => (NotificationJobStatus::FailedRetryable, FailureCode::Provider5xx, false),
    }
}

#[allow(clippy::too_many_arguments)]
async fn persist_failed_attempt(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    policy: &StoreNotificationPolicyDto,
    spec: &DispatchAttemptSpec<'_>,
    provider_label: &str,
    mut next_st: NotificationJobStatus,
    fc: FailureCode,
    mut permanent_wipe: bool,
    http_code: Option<i64>,
    enc_s: Option<&str>,
    segs: Option<i64>,
    raw_detail: &str,
    now_ms: i64,
) -> Result<(), EngineError> {
    if next_st == NotificationJobStatus::FailedRetryable && spec.attempt_no >= spec.max_attempts {
        next_st = NotificationJobStatus::DeadLetter;
        permanent_wipe = true;
    }
    let final_wipe = permanent_wipe || !spec.ephemeral_flag;
    let shift = u32::try_from(spec.attempt_no.saturating_sub(1)).unwrap_or(0).min(6);
    let backoff_ms = 30_000_i64.saturating_mul(1_i64 << shift);
    let next_run = if next_st == NotificationJobStatus::FailedRetryable {
        now_ms.saturating_add(backoff_ms)
    } else {
        now_ms
    };
    let clean_detail = scrub_log_detail(raw_detail, spec.ephemeral_secrets);
    let upd = build_job_outcome_stmt(
        &ctx.shop_id,
        spec.job_id,
        spec.job_version,
        next_st,
        Some(fc),
        spec.strict_byo_only,
        1,
        next_run,
        None,
        None,
        final_wipe,
        now_ms,
    );
    let log = build_delivery_log_stmt(
        &ctx.shop_id,
        spec.job_id,
        spec.attempt_no,
        spec.channel,
        provider_label,
        next_st,
        Some(fc),
        None,
        http_code,
        enc_s,
        segs,
        spec.redacted_str,
        Some(&clean_detail),
        now_ms,
    );
    let ev = OutboxMutation::named(
        "notification.attempt_failed",
        json!({ "job_id": spec.job_id.as_str(), "code": fc.as_str() }),
    );
    commit_with_outbox(rt.store_db, rt.sink, ctx, vec![upd, log], ev, now_ms).await?;
    if next_st == NotificationJobStatus::DeadLetter {
        let _ = upsert_failure_group_bell(
            rt.store_db,
            &ctx.shop_id,
            policy,
            spec.channel,
            provider_label,
            fc,
            now_ms,
        )
        .await;
    }
    let _ = evaluate_high_bounce_auto_pause(rt.store_db, rt.sink, ctx, policy, now_ms).await?;
    Ok(())
}

/// Dispatches once via `MailboxService`, updates job + delivery log atomically, and wipes ephemeral secrets on terminal/success outcomes.
pub async fn execute_mailbox_attempt(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    policy: &StoreNotificationPolicyDto,
    spec: DispatchAttemptSpec<'_>,
    now_ms: i64,
) -> Result<(), EngineError> {
    let sms_meta = if spec.channel == OrchestratorChannel::Sms {
        let txt = spec
            .bridge_res
            .resolved_sms_text
            .as_deref()
            .or_else(|| spec.runtime_vars.get("text").and_then(Value::as_str))
            .unwrap_or("");
        Some(analyze_sms_segments(txt))
    } else {
        None
    };
    let enc_s = sms_meta.as_ref().map(|m| match m.encoding {
        SmsEncoding::Gsm7 => "GSM7",
        SmsEncoding::Ucs2 => "UCS2",
    });
    let segs = sms_meta.as_ref().map(|m| i64::try_from(m.segments).unwrap_or(1));

    let Some(mb_channel) = spec.channel.to_mailbox_channel() else {
        return Ok(());
    };
    let allow_sender_override = spec.allow_custom_from && !spec.block_pre_rendered_override;
    let from_override = if allow_sender_override {
        spec.from_email_override.clone()
    } else {
        None
    };
    let name_override = if allow_sender_override {
        spec.from_name_override.clone()
    } else {
        None
    };
    let (pre_sub, pre_html, pre_txt) = if spec.block_pre_rendered_override {
        (None, None, None)
    } else if let Some(ref sms_body) = spec.bridge_res.resolved_sms_text {
        (
            Some(spec.template_key.to_string()),
            Some(String::new()),
            Some(sms_body.clone()),
        )
    } else {
        (
            spec.runtime_vars.get("subject").and_then(Value::as_str).map(ToString::to_string),
            spec.runtime_vars.get("html").and_then(Value::as_str).map(ToString::to_string),
            spec.runtime_vars.get("text").and_then(Value::as_str).map(ToString::to_string),
        )
    };

    let effective_provider = spec.preferred_provider.or_else(|| {
        spec.bridge_res.custom_bridge.as_ref().map(|_| match spec.channel {
            OrchestratorChannel::Sms => NotificationProviderKind::CustomSmsBridge,
            OrchestratorChannel::Whatsapp => NotificationProviderKind::CustomWhatsappBridge,
            _ => NotificationProviderKind::CustomEmailBridge,
        })
    });

    let mb_res = MailboxService::dispatch_orchestrated_notification(
        rt.mail_db,
        rt.sink,
        ctx,
        rt.transport,
        rt.platform_secrets,
        rt.master_seal_key,
        DispatchOrchestratedInput {
            base: DispatchTransactionalInput {
                idempotency_key: format!("orch:{}:{}", spec.idempotency_key, spec.attempt_no),
                lane: spec.mailbox_lane,
                channel: mb_channel,
                preferred_provider: effective_provider,
                use_byo_if_configured: spec.strict_byo_only,
                to_recipient: spec.clean_target.to_string(),
                template_key: spec.template_key.to_string(),
                locale_code: Some(spec.locale_code.to_string()),
                variables: spec.runtime_vars.clone(),
                from_email_override: from_override,
                reply_to_override: None,
                is_otp: spec.is_otp,
                attachments: Vec::new(),
            },
            strict_byo_only: spec.strict_byo_only,
            allow_custom_from: allow_sender_override,
            from_name_override: name_override,
            custom_bridge_secret: spec.bridge_res.custom_bridge_secret.clone(),
            pre_rendered_subject: pre_sub,
            pre_rendered_html: pre_html,
            pre_rendered_text: pre_txt,
            extra_headers: spec.extra_headers.clone(),
            inline_attachments: Vec::new(),
            dlt_meta: spec.bridge_res.dlt_meta.clone(),
            wa_template: spec.wa_template.clone(),
            custom_bridge: spec.bridge_res.custom_bridge.clone(),
        },
        now_ms,
    )
    .await;

    match mb_res {
        Ok(rec) if rec.status == NotificationStatus::Success => {
            let upd = build_job_outcome_stmt(
                &ctx.shop_id,
                spec.job_id,
                spec.job_version,
                NotificationJobStatus::Sent,
                None,
                rec.is_byo,
                1,
                now_ms,
                rec.external_id.as_deref(),
                Some(rec.id.as_str()),
                true,
                now_ms,
            );
            let log = build_delivery_log_stmt(
                &ctx.shop_id,
                spec.job_id,
                spec.attempt_no,
                spec.channel,
                rec.provider.as_str(),
                NotificationJobStatus::Sent,
                None,
                rec.external_id.as_deref(),
                Some(200),
                enc_s,
                segs,
                spec.redacted_str,
                None,
                now_ms,
            );
            let ev = OutboxMutation::named(
                "notification.sent",
                json!({ "job_id": spec.job_id.as_str(), "provider": rec.provider.as_str() }),
            );
            commit_with_outbox(rt.store_db, rt.sink, ctx, vec![upd, log], ev, now_ms).await?;
        }
        Ok(rec) if rec.status == NotificationStatus::Suppressed => {
            persist_failed_attempt(
                rt,
                ctx,
                policy,
                &spec,
                rec.provider.as_str(),
                NotificationJobStatus::Suppressed,
                FailureCode::HardBounce,
                true,
                None,
                enc_s,
                segs,
                rec.error_message.as_deref().unwrap_or("Recipient suppressed"),
                now_ms,
            )
            .await?;
        }
        Ok(rec) => {
            let http_code = parse_provider_http_status(rec.error_message.as_deref());
            let (st, fc, wipe) = classify_provider_http_failure(http_code);
            persist_failed_attempt(
                rt,
                ctx,
                policy,
                &spec,
                rec.provider.as_str(),
                st,
                fc,
                wipe,
                http_code,
                enc_s,
                segs,
                rec.error_message.as_deref().unwrap_or("Provider dispatch failed"),
                now_ms,
            )
            .await?;
        }
        Err(err) => {
            let (next_st, fc, wipe) = classify_delivery_failure(&err);
            persist_failed_attempt(
                rt,
                ctx,
                policy,
                &spec,
                spec.preferred_provider.map(|p| p.as_str()).unwrap_or("UNRESOLVED"),
                next_st,
                fc,
                wipe,
                None,
                enc_s,
                segs,
                &err.to_string(),
                now_ms,
            )
            .await?;
        }
    }
    Ok(())
}

pub fn merge_runtime_ephemeral(
    base: &Map<String, Value>,
    ephemeral: &BTreeMap<String, SecretString>,
) -> Map<String, Value> {
    let mut vars = base.clone();
    for (k, v) in ephemeral {
        vars.insert(k.clone(), Value::String(v.expose_secret().to_string()));
    }
    vars
}
