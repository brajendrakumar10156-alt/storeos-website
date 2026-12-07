//! Encrypted BYO & Platform Notification Provider Configs (`seal_secret_v2`),
//! Bilingual `minijinja` Template CRUD, and Email Suppression List Management.

use crate::decoders::{
    decode_provider_row, decode_suppression_row, decode_template_row,
};
use crate::dispatch_helpers::provider_secret_aad;
use crate::inputs::{
    AddSuppressionInput, UpsertProviderConfigInput, UpsertTemplateInput,
};
use crate::models::{
    EmailSuppressionDto, NotificationProviderConfigDto, NotificationProviderKind,
    NotificationTemplateDto,
};
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::types::{
    EmailSuppressionId, EngineError, NotificationProviderId, NotificationTemplateId,
    RequestContext, SecretString,
};
use storeos_mod_common::{
    commit_with_outbox, guard_platform, guard_read, guard_write, require_non_empty,
    validate_email_basic, OutboxMutation,
};

pub async fn upsert_provider_config(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_seal_key: &SecretString,
    input: UpsertProviderConfigInput,
    now_ms: i64,
) -> Result<NotificationProviderConfigDto, EngineError> {
    if input.is_platform_lane || !input.is_byo {
        guard_platform(ctx, "mail_provider", "upsert")?;
    } else {
        guard_write(ctx, &ctx.shop_id, "mail_domain", "update")?;
    }
    if let Some(ref f) = input.from_email {
        let _ = validate_email_basic(f, "INVALID_EMAIL")?;
    }
    if let Some(ep) = input
        .region_or_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let looks_like_url = ep.contains("://")
            || ep.starts_with('/')
            || matches!(
                input.provider,
                NotificationProviderKind::KumoMta
                    | NotificationProviderKind::CustomEmailBridge
                    | NotificationProviderKind::CustomSmsBridge
                    | NotificationProviderKind::CustomWhatsappBridge
            )
            || (input.provider == NotificationProviderKind::ZeptoMail && ep.contains('.'));
        if looks_like_url {
            let _ = storeos_kernel::security::sanitize::validate_public_https_url(ep)?;
        } else if ep.len() > 64
            || !ep
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(EngineError::Validation {
                code: "INVALID_PROVIDER_REGION",
                message: "Provider region slug must be 1..=64 safe ASCII chars or public HTTPS URL"
                    .to_string(),
            });
        }
    }

    let existing = mail_db
        .query_one_opt(
            "SELECT * FROM notification_provider_configs
             WHERE shop_id = ? AND provider = ? AND channel = ? AND is_byo = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![
                (&ctx.shop_id).into(),
                input.provider.as_str().into(),
                input.channel.as_str().into(),
                input.is_byo.into(),
            ],
        )
        .await?;

    let aad = provider_secret_aad(&ctx.shop_id, input.provider, input.channel, input.is_byo);
    let sealed_secret = match input.api_secret {
        Some(ref sec) if !sec.expose_secret().trim().is_empty() => {
            Some(seal_secret_v2(master_seal_key, &aad, sec)?)
        }
        _ => match existing
            .as_ref()
            .and_then(|r| r.get("secret_enc"))
            .and_then(Value::as_str)
        {
            Some(prev) if !prev.is_empty() => Some(prev.to_string()),
            _ if input.provider == NotificationProviderKind::LocalStub => None,
            _ => {
                return Err(EngineError::Validation {
                    code: "PROVIDER_SECRET_REQUIRED",
                    message: format!(
                        "API secret required when creating {} provider",
                        input.provider.as_str()
                    ),
                });
            }
        },
    };

    let (id, is_insert) = match existing {
        Some(ref r) => (decode_provider_row(r)?.id, false),
        None => (NotificationProviderId::new(), true),
    };

    let stmt = if is_insert {
        SqlStmt::new(
            "INSERT INTO notification_provider_configs (
                id, shop_id, provider, channel, is_byo, is_platform_lane, is_enabled,
                from_email, from_name, region_or_endpoint, secret_enc, version, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                input.provider.as_str().into(),
                input.channel.as_str().into(),
                input.is_byo.into(),
                input.is_platform_lane.into(),
                input.is_enabled.into(),
                input.from_email.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.from_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.region_or_endpoint.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                sealed_secret.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
            ],
        )
    } else {
        SqlStmt::new(
            "UPDATE notification_provider_configs
             SET is_platform_lane = ?, is_enabled = ?, from_email = ?, from_name = ?,
                 region_or_endpoint = ?, secret_enc = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![
                input.is_platform_lane.into(),
                input.is_enabled.into(),
                input.from_email.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.from_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.region_or_endpoint.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                sealed_secret.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&id).into(),
            ],
        )
    };

    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "mailbox.provider.upserted",
            json!({ "provider": input.provider.as_str(), "is_byo": input.is_byo }),
        ),
        now_ms,
    )
    .await?;

    let row = mail_db
        .query_one_opt(
            "SELECT * FROM notification_provider_configs WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_provider".to_string(),
            id: id.as_str().to_string(),
        })?;
    decode_provider_row(&row)
}

pub async fn list_provider_configs(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<NotificationProviderConfigDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mail_domain", "read")?;
    let res = mail_db
        .query_all(
            "SELECT * FROM notification_provider_configs WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY updated_at_ms DESC",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_provider_row).collect()
}

pub async fn upsert_template(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertTemplateInput,
    now_ms: i64,
) -> Result<NotificationTemplateDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "mail_domain", "update")?;
    let key = require_non_empty(&input.template_key, "INVALID_TEMPLATE_KEY", "template_key", 80)?;
    let locale = require_non_empty(&input.locale_code, "INVALID_LOCALE", "locale_code", 24)?;
    let id = NotificationTemplateId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO notification_templates (id, shop_id, template_key, locale_code, channel, subject_tpl, html_tpl, text_tpl, is_active, updated_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(shop_id, template_key, locale_code, channel) DO UPDATE SET
            subject_tpl = excluded.subject_tpl,
            html_tpl = excluded.html_tpl,
            text_tpl = excluded.text_tpl,
            is_active = excluded.is_active,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            key.as_str().into(),
            locale.as_str().into(),
            input.channel.as_str().into(),
            input.subject_tpl.into(),
            input.html_tpl.into(),
            input.text_tpl.into(),
            input.is_active.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("mailbox.template.upserted", json!({ "key": key })),
        now_ms,
    )
    .await?;
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM notification_templates WHERE shop_id = ? AND template_key = ? AND locale_code = ? AND channel = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), key.into(), locale.into(), input.channel.as_str().into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_template".to_string(),
            id: id.as_str().to_string(),
        })?;
    decode_template_row(&row)
}

pub async fn add_suppression(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AddSuppressionInput,
    now_ms: i64,
) -> Result<EmailSuppressionDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "notification", "create")?;
    let clean_email = validate_email_basic(&input.email, "INVALID_EMAIL")?;
    let id = EmailSuppressionId::new();
    let stmt = SqlStmt::new(
        "INSERT OR IGNORE INTO email_suppressions (id, shop_id, email, reason, source_provider, detail, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            clean_email.as_str().into(),
            input.reason.as_str().into(),
            input.source_provider.into(),
            input.detail.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("mailbox.suppression.added", json!({ "email": clean_email })),
        now_ms,
    )
    .await?;
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM email_suppressions WHERE shop_id = ? AND LOWER(email) = LOWER(?) LIMIT 1",
            vec![(&ctx.shop_id).into(), clean_email.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "email_suppression".to_string(),
            id: id.as_str().to_string(),
        })?;
    decode_suppression_row(&row)
}

pub async fn list_suppressions(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<EmailSuppressionDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification", "read")?;
    let res = mail_db
        .query_all(
            "SELECT * FROM email_suppressions WHERE shop_id = ? ORDER BY created_at_ms DESC LIMIT 200",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_suppression_row).collect()
}
