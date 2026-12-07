//! Strict Dual-Lane Transactional & Branded Dispatch Service:
//! - Lane 1 (`PlatformTransactional`): OTP + GST Invoices ALWAYS enabled (`0` Inbox credit cut, `0` HTML/OTP SQL bloat)
//! - Lane 2 (`MerchantBranded` / `MerchantInbox`): Verified Custom Domain + Multi-Provider (`Resend`, `ZeptoMail`, `AmazonSes`, `ElasticEmail`, etc.).

use crate::decoders::decode_notification_row;
use crate::dispatch_helpers::{
    enforce_otp_rate_limit, guard_dispatch_actor, load_active_template, mask_recipient,
    record_suppressed_notification, resolve_provider_and_secret,
    resolve_provider_and_secret_for_orchestrator, resolve_sender_address, validate_phone_basic,
    OTP_DAILY_WINDOW_MS,
};
use crate::inputs::{DispatchOrchestratedInput, DispatchTransactionalInput};
use crate::models::{
    NotificationChannel, NotificationLane, NotificationProviderKind, NotificationRecordDto,
    NotificationStatus,
};
use crate::policy_service::ensure_mail_policy;
use crate::providers::traits::{
    prepare_provider_dispatch, CustomBridgeDispatchSpec, DispatchEnvelope, DltDispatchMeta,
    NotificationHttpTransport, PlatformSecretsMap, ResolvedInlineAttachment,
    WhatsappTemplatePayload,
};
use crate::templates::render_notification_template;
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::security::sanitize::{canonicalize_email_key, validate_public_https_url};
use storeos_kernel::types::{Actor, EngineError, NotificationId, RequestContext, SecretString};
use storeos_mod_common::{commit_with_outbox, require_non_empty, validate_email_basic, OutboxMutation};

enum SecretResolutionMode<'a> {
    Single(Option<&'a SecretString>),
    Multi {
        map: &'a PlatformSecretsMap,
        strict_byo_only: bool,
        allow_custom_from: bool,
        custom_bridge_secret: Option<&'a SecretString>,
    },
}

#[derive(Default)]
struct OrchestratedExtras {
    from_name_override: Option<String>,
    pre_rendered_subject: Option<String>,
    pre_rendered_html: Option<String>,
    pre_rendered_text: Option<String>,
    extra_headers: Vec<(String, String)>,
    inline_attachments: Vec<ResolvedInlineAttachment>,
    dlt_meta: Option<DltDispatchMeta>,
    wa_template: Option<WhatsappTemplatePayload>,
    custom_bridge: Option<CustomBridgeDispatchSpec>,
}

#[allow(clippy::too_many_arguments)]
pub async fn dispatch_notification(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    transport: &dyn NotificationHttpTransport,
    platform_default_secret: Option<&SecretString>,
    master_seal_key: &SecretString,
    input: DispatchTransactionalInput,
    now_ms: i64,
) -> Result<NotificationRecordDto, EngineError> {
    dispatch_notification_internal(
        mail_db,
        sink,
        ctx,
        transport,
        SecretResolutionMode::Single(platform_default_secret),
        master_seal_key,
        input,
        OrchestratedExtras::default(),
        now_ms,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn dispatch_orchestrated_notification(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    transport: &dyn NotificationHttpTransport,
    platform_secrets: &PlatformSecretsMap,
    master_seal_key: &SecretString,
    input: DispatchOrchestratedInput,
    now_ms: i64,
) -> Result<NotificationRecordDto, EngineError> {
    let extras = OrchestratedExtras {
        from_name_override: input.from_name_override,
        pre_rendered_subject: input.pre_rendered_subject,
        pre_rendered_html: input.pre_rendered_html,
        pre_rendered_text: input.pre_rendered_text,
        extra_headers: input.extra_headers,
        inline_attachments: input.inline_attachments,
        dlt_meta: input.dlt_meta,
        wa_template: input.wa_template,
        custom_bridge: input.custom_bridge,
    };
    dispatch_notification_internal(
        mail_db,
        sink,
        ctx,
        transport,
        SecretResolutionMode::Multi {
            map: platform_secrets,
            strict_byo_only: input.strict_byo_only,
            allow_custom_from: input.allow_custom_from,
            custom_bridge_secret: input.custom_bridge_secret.as_ref(),
        },
        master_seal_key,
        input.base,
        extras,
        now_ms,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_notification_internal(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    transport: &dyn NotificationHttpTransport,
    secret_mode: SecretResolutionMode<'_>,
    master_seal_key: &SecretString,
    input: DispatchTransactionalInput,
    extras: OrchestratedExtras,
    now_ms: i64,
) -> Result<NotificationRecordDto, EngineError> {
    guard_dispatch_actor(ctx, &input)?;
    if matches!(ctx.actor, Actor::PublishableStorefront { .. })
        && (extras.pre_rendered_subject.is_some()
            || extras.pre_rendered_html.is_some()
            || extras.pre_rendered_text.is_some()
            || input.from_email_override.is_some()
            || extras.from_name_override.is_some())
    {
        return Err(EngineError::Forbidden {
            resource: "notification".into(),
            operation: "storefront_override_denied".into(),
        });
    }
    let idem_key = require_non_empty(&input.idempotency_key, "INVALID_IDEMPOTENCY", "idempotency_key", 120)?;

    if let Some(prev) = mail_db
        .query_one_opt(
            "SELECT * FROM notifications WHERE shop_id = ? AND idempotency_key = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), idem_key.as_str().into()],
        )
        .await?
    {
        return decode_notification_row(&prev);
    }

    let policy = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;
    if input.lane == NotificationLane::MerchantInbox && !policy.inbox_enabled {
        return Err(EngineError::Forbidden {
            resource: "mailbox:inbox".to_string(),
            operation: "inbox_disabled_by_platform".to_string(),
        });
    }

    let clean_recipient = match input.channel {
        NotificationChannel::Email => validate_email_basic(&input.to_recipient, "INVALID_EMAIL")?,
        NotificationChannel::Sms | NotificationChannel::Whatsapp => {
            validate_phone_basic(&input.to_recipient)?
        }
        NotificationChannel::Webhook => validate_public_https_url(&input.to_recipient)?,
    };

    let canon_email = canonicalize_email_key(&clean_recipient);
    if input.channel == NotificationChannel::Email
        && let Some(sup_row) = mail_db
            .query_one_opt(
                "SELECT reason FROM email_suppressions WHERE shop_id = ? AND (LOWER(email) = LOWER(?) OR LOWER(email) = LOWER(?)) LIMIT 1",
                vec![(&ctx.shop_id).into(), clean_recipient.as_str().into(), canon_email.as_str().into()],
            )
            .await?
    {
        let reason = sup_row.get("reason").and_then(Value::as_str).unwrap_or("SUPPRESSED");
        return record_suppressed_notification(
            mail_db,
            sink,
            ctx,
            &idem_key,
            &input,
            &clean_recipient,
            reason,
            now_ms,
        )
        .await;
    }

    if input.is_otp {
        enforce_otp_rate_limit(mail_db, &ctx.shop_id, &clean_recipient, policy.otp_daily_limit, now_ms)
            .await?;
    }

    let allow_custom_from = match secret_mode {
        SecretResolutionMode::Single(_) => input.lane != NotificationLane::PlatformTransactional,
        SecretResolutionMode::Multi { allow_custom_from, .. } => allow_custom_from,
    };
    let (provider_kind, is_byo, secret_plain, prov_from, prov_name, region) = match secret_mode {
        SecretResolutionMode::Single(plat_sec) => {
            resolve_provider_and_secret(mail_db, &ctx.shop_id, &input, plat_sec, master_seal_key)
                .await?
        }
        SecretResolutionMode::Multi {
            map,
            strict_byo_only,
            custom_bridge_secret,
            ..
        } => {
            resolve_provider_and_secret_for_orchestrator(
                mail_db,
                &ctx.shop_id,
                &input,
                map,
                strict_byo_only,
                custom_bridge_secret,
                master_seal_key,
            )
            .await?
        }
    };

    if input.channel == NotificationChannel::Webhook
        && !matches!(
            provider_kind,
            NotificationProviderKind::CustomEmailBridge
                | NotificationProviderKind::CustomSmsBridge
                | NotificationProviderKind::CustomWhatsappBridge
                | NotificationProviderKind::LocalStub
        )
    {
        return Err(EngineError::Forbidden {
            resource: "notification:webhook".into(),
            operation: "webhook_platform_provider_denied".into(),
        });
    }

    let from_email = resolve_sender_address(
        mail_db,
        &ctx.shop_id,
        input.lane,
        allow_custom_from,
        input.from_email_override.as_deref(),
        prov_from.as_deref(),
    )
    .await?;

    let (subject, html_body, text_body) = match (
        extras.pre_rendered_subject,
        extras.pre_rendered_html,
        extras.pre_rendered_text,
    ) {
        (Some(sub), Some(html), Some(txt)) => {
            (sub.replace(['\r', '\n', '\0'], " ").trim().to_string(), html, txt)
        }
        (opt_sub, opt_html, opt_txt) => {
            let custom_tpl = load_active_template(mail_db, &ctx.shop_id, &input).await?;
            let rendered = render_notification_template(
                custom_tpl.as_ref(),
                &input.template_key,
                &input.variables,
            )?;
            let sub = opt_sub
                .map(|s| s.replace(['\r', '\n', '\0'], " ").trim().to_string())
                .unwrap_or(rendered.subject);
            (
                sub,
                opt_html.unwrap_or(rendered.html_body),
                opt_txt.unwrap_or(rendered.text_body),
            )
        }
    };

    let effective_from_name = if !allow_custom_from || input.lane == NotificationLane::PlatformTransactional {
        None
    } else {
        extras
            .from_name_override
            .as_deref()
            .map(|s| s.replace(['\r', '\n', '\0'], " ").trim().chars().take(80).collect::<String>())
            .filter(|s| !s.is_empty())
            .or(prov_name)
    };

    let env = DispatchEnvelope {
        idempotency_key: idem_key.clone(),
        from_email: from_email.clone(),
        from_name: effective_from_name,
        to_recipient: clean_recipient.clone(),
        reply_to: input.reply_to_override.clone(),
        subject,
        html_body,
        text_body,
        in_reply_to: None,
        references_header: None,
        template_key: input.template_key.clone(),
        region_or_endpoint: region,
        variables: input.variables.clone(),
        extra_headers: extras.extra_headers,
        inline_attachments: extras.inline_attachments,
        dlt_meta: extras.dlt_meta,
        wa_template: extras.wa_template,
        custom_bridge: extras.custom_bridge,
    };
    let req = prepare_provider_dispatch(provider_kind, secret_plain.expose_secret(), &env, now_ms)?;
    let is_gas_url = req.url.to_ascii_lowercase().starts_with("https://script.google.com/macros/s/");
    let (status_code, resp_json) = transport.execute_json(req).await?;
    let is_gas_redir_ok = is_gas_url
        && matches!(status_code, 302 | 303)
        && resp_json
            .get("redirect_location")
            .or_else(|| resp_json.get("location"))
            .and_then(Value::as_str)
            .is_some_and(|loc| {
                validate_public_https_url(loc)
                    .ok()
                    .and_then(|safe| url::Url::parse(&safe).ok())
                    .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                    .is_some_and(|h| h == "script.googleusercontent.com" || h == "script.google.com")
            });
    let ok = (200..300).contains(&status_code) || is_gas_redir_ok;
    let notif_status = if ok {
        NotificationStatus::Success
    } else {
        NotificationStatus::Failed
    };
    let external_id = resp_json.get("id").and_then(Value::as_str).map(ToString::to_string);
    let err_msg = (!ok).then(|| format!("Provider HTTP {status_code}"));

    let credit_deducted: i64 = if ok && input.lane == NotificationLane::MerchantInbox && !is_byo {
        1
    } else {
        0
    };
    let notif_id = NotificationId::new();
    let to_masked = mask_recipient(&clean_recipient);
    let mut stmts = Vec::new();
    if credit_deducted > 0 {
        stmts.push(SqlStmt::new(
            "UPDATE store_mail_policies SET inbox_credits = inbox_credits - 1, updated_at_ms = ?
             WHERE shop_id = ? AND inbox_enabled = 1 AND inbox_credits >= 1",
            vec![now_ms.into(), (&ctx.shop_id).into()],
        ));
    }
    stmts.push(SqlStmt::new(
        "INSERT INTO notifications (
            id, shop_id, idempotency_key, lane, channel, provider, is_byo, credit_deducted,
            template_key, from_addr, to_masked, status, external_id, error_message, created_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&notif_id).into(),
            (&ctx.shop_id).into(),
            idem_key.as_str().into(),
            input.lane.as_str().into(),
            input.channel.as_str().into(),
            provider_kind.as_str().into(),
            is_byo.into(),
            credit_deducted.into(),
            input.template_key.as_str().into(),
            from_email.as_str().into(),
            to_masked.as_str().into(),
            notif_status.as_str().into(),
            external_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            err_msg.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
        ],
    ));
    if ok && input.is_otp {
        let r_hash = sha256_hex(canon_email.as_bytes());
        stmts.push(SqlStmt::new(
            "INSERT INTO otp_rate_state (shop_id, recipient_hash, last_sent_at_ms, window_start_ms, window_count)
             VALUES (?, ?, ?, ?, 1)
             ON CONFLICT(shop_id, recipient_hash) DO UPDATE SET
                last_sent_at_ms = excluded.last_sent_at_ms,
                window_start_ms = CASE WHEN excluded.last_sent_at_ms - otp_rate_state.window_start_ms >= ? THEN excluded.last_sent_at_ms ELSE otp_rate_state.window_start_ms END,
                window_count = CASE WHEN excluded.last_sent_at_ms - otp_rate_state.window_start_ms >= ? THEN 1 ELSE otp_rate_state.window_count + 1 END",
            vec![
                (&ctx.shop_id).into(),
                r_hash.into(),
                now_ms.into(),
                now_ms.into(),
                OTP_DAILY_WINDOW_MS.into(),
                OTP_DAILY_WINDOW_MS.into(),
            ],
        ));
    }

    let event = OutboxMutation::from_event(DomainEvent::NotificationDispatched {
        shop_id: ctx.shop_id.clone(),
        notification_id: notif_id.clone(),
        lane: input.lane.as_str().to_string(),
        provider: provider_kind.as_str().to_string(),
    })?;
    let res = commit_with_outbox(mail_db, sink, ctx, stmts, event, now_ms).await?;
    if credit_deducted > 0 && res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Insufficient inbox credits during dispatch".to_string(),
        });
    }
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM notifications WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&notif_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification".to_string(),
            id: notif_id.as_str().to_string(),
        })?;
    decode_notification_row(&row)
}
