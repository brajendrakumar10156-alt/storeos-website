//! Shared provider secret resolution, OTP rate limiting, suppression recording,
//! RBAC dispatch guard, and audit listing helpers for `dispatch_service`.

use crate::decoders::{
    decode_domain_row, decode_notification_row, decode_provider_row, decode_template_row,
};
use crate::domains_service::{find_verified_domain_for_sender, DEFAULT_PLATFORM_SENDER};
use crate::inputs::DispatchTransactionalInput;
use crate::models::{
    NotificationChannel, NotificationLane, NotificationProviderKind, NotificationRecordDto,
    NotificationTemplateDto,
};
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::{auth_tokens::unseal_secret_v2, hmac::sha256_hex, sanitize::canonicalize_email_key};
use storeos_kernel::types::{Actor, EngineError, NotificationId, RequestContext, SecretString, ShopId};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, validate_email_basic, OutboxMutation};

pub const OTP_COOLDOWN_MS: i64 = 60_000;
pub const OTP_DAILY_WINDOW_MS: i64 = 86_400_000;

pub async fn list_notifications(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
    limit: i64,
) -> Result<Vec<NotificationRecordDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification", "read")?;
    let clamped = limit.clamp(1, 500);
    let res = mail_db
        .query_all(
            "SELECT * FROM notifications WHERE shop_id = ? ORDER BY created_at_ms DESC LIMIT ?",
            vec![(&ctx.shop_id).into(), clamped.into()],
        )
        .await?;
    res.rows.iter().map(decode_notification_row).collect()
}

pub fn provider_secret_aad(
    shop_id: &ShopId,
    provider: NotificationProviderKind,
    channel: NotificationChannel,
    is_byo: bool,
) -> String {
    format!(
        "{}:{}:{}:{}",
        shop_id.as_str(),
        provider.as_str(),
        channel.as_str(),
        is_byo
    )
}

#[allow(clippy::type_complexity)]
async fn query_enabled_byo_provider(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    channel: NotificationChannel,
    preferred_provider: Option<NotificationProviderKind>,
    master_seal_key: &SecretString,
) -> Result<
    Option<(
        NotificationProviderKind,
        bool,
        SecretString,
        Option<String>,
        Option<String>,
        Option<String>,
    )>,
    EngineError,
> {
    let rows = mail_db
        .query_all(
            "SELECT * FROM notification_provider_configs
             WHERE shop_id = ? AND channel = ? AND is_byo = 1 AND is_enabled = 1 AND deleted_at_ms IS NULL
             ORDER BY CASE WHEN provider = 'LOCAL_STUB' THEN 1 ELSE 0 END ASC, updated_at_ms DESC, id ASC",
            vec![shop_id.into(), channel.as_str().into()],
        )
        .await?;
    for r in &rows.rows {
        let dto = decode_provider_row(r)?;
        if preferred_provider.is_some_and(|p| p != dto.provider)
            || (dto.provider == NotificationProviderKind::LocalStub
                && preferred_provider != Some(NotificationProviderKind::LocalStub))
        {
            continue;
        }
        let sec = match r.get("secret_enc").and_then(Value::as_str) {
            Some(enc) if !enc.is_empty() => {
                let aad = provider_secret_aad(shop_id, dto.provider, dto.channel, true);
                unseal_secret_v2(master_seal_key, &aad, enc)?
            }
            _ if dto.provider == NotificationProviderKind::LocalStub => SecretString::new("stub"),
            _ => {
                return Err(EngineError::Unauthorized(
                    "BYO provider secret missing".to_string(),
                ));
            }
        };
        return Ok(Some((
            dto.provider,
            true,
            sec,
            dto.from_email,
            dto.from_name,
            dto.region_or_endpoint,
        )));
    }
    Ok(None)
}

pub async fn resolve_provider_and_secret(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    input: &DispatchTransactionalInput,
    platform_default_secret: Option<&SecretString>,
    master_seal_key: &SecretString,
) -> Result<
    (
        NotificationProviderKind,
        bool,
        SecretString,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    EngineError,
> {
    let want_byo =
        input.use_byo_if_configured && input.lane != NotificationLane::PlatformTransactional;
    if want_byo
        && let Some(found) = query_enabled_byo_provider(
            mail_db,
            shop_id,
            input.channel,
            input.preferred_provider,
            master_seal_key,
        )
        .await?
    {
        return Ok(found);
    }

    let fallback_kind = input.preferred_provider.unwrap_or(match input.channel {
        NotificationChannel::Email => NotificationProviderKind::Resend,
        NotificationChannel::Whatsapp => NotificationProviderKind::MetaWhatsapp,
        NotificationChannel::Sms => NotificationProviderKind::Msg91Sms,
        NotificationChannel::Webhook => NotificationProviderKind::LocalStub,
    });
    let sec = match platform_default_secret {
        Some(s) if !s.expose_secret().trim().is_empty() => s.clone(),
        _ if fallback_kind == NotificationProviderKind::LocalStub => SecretString::new("stub"),
        _ => return Err(EngineError::Unauthorized(format!("Platform API secret not configured for {}", fallback_kind.as_str()))),
    };
    Ok((fallback_kind, false, sec, None, None, None))
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub async fn resolve_provider_and_secret_for_orchestrator(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    input: &DispatchTransactionalInput,
    plat_map: &crate::providers::PlatformSecretsMap,
    strict_byo_only: bool,
    custom_bridge_secret: Option<&SecretString>,
    master_seal_key: &SecretString,
) -> Result<(NotificationProviderKind, bool, SecretString, Option<String>, Option<String>, Option<String>), EngineError> {
    if strict_byo_only && !input.use_byo_if_configured {
        return Err(EngineError::Unauthorized("Strict BYO mode forbids platform fallback".into()));
    }
    if let (Some(p), Some(sec)) = (input.preferred_provider, custom_bridge_secret)
        && matches!(
            p,
            NotificationProviderKind::CustomEmailBridge
                | NotificationProviderKind::CustomSmsBridge
                | NotificationProviderKind::CustomWhatsappBridge
        )
        && !sec.expose_secret().trim().is_empty()
    {
        if !input.use_byo_if_configured {
            return Err(EngineError::Unauthorized("Custom bridge secret requires BYO mode".into()));
        }
        return Ok((p, true, sec.clone(), None, None, None));
    }
    if strict_byo_only {
        return query_enabled_byo_provider(mail_db, shop_id, input.channel, input.preferred_provider, master_seal_key)
            .await?
            .ok_or_else(|| {
                EngineError::Unauthorized(format!("No enabled BYO provider configured for {} in strict BYO mode", input.channel.as_str()))
            });
    }

    let fallback_plat = match input.preferred_provider {
        Some(p) => {
            if !p.allows_platform_secret() {
                if p == NotificationProviderKind::LocalStub {
                    None
                } else {
                    return Err(EngineError::Unauthorized(format!(
                        "Provider {} requires BYO credentials and cannot use platform secrets",
                        p.as_str()
                    )));
                }
            } else {
                let sec = plat_map.get(&p).ok_or_else(|| {
                    EngineError::Unauthorized(format!(
                        "Platform API secret not configured for {}",
                        p.as_str()
                    ))
                })?;
                Some(sec)
            }
        }
        None => {
            let fallback = match input.channel {
                NotificationChannel::Email => NotificationProviderKind::Resend,
                NotificationChannel::Whatsapp => NotificationProviderKind::MetaWhatsapp,
                NotificationChannel::Sms => NotificationProviderKind::Msg91Sms,
                NotificationChannel::Webhook => NotificationProviderKind::LocalStub,
            };
            if fallback.allows_platform_secret() {
                plat_map.get(&fallback)
            } else {
                None
            }
        }
    };
    resolve_provider_and_secret(mail_db, shop_id, input, fallback_plat, master_seal_key).await
}

pub async fn resolve_sender_address(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    lane: NotificationLane,
    allow_custom_from: bool,
    override_from: Option<&str>,
    provider_from: Option<&str>,
) -> Result<String, EngineError> {
    if lane == NotificationLane::PlatformTransactional || !allow_custom_from {
        return Ok(DEFAULT_PLATFORM_SENDER.to_string());
    }
    if let Some(raw) = override_from.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = validate_email_basic(raw, "INVALID_EMAIL")?;
        let _ = find_verified_domain_for_sender(mail_db, shop_id, &clean).await?;
        return Ok(clean);
    }
    if let Some(pf) = provider_from.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = validate_email_basic(pf, "INVALID_EMAIL")?;
        let _ = find_verified_domain_for_sender(mail_db, shop_id, &clean).await?;
        return Ok(clean);
    }
    let res = mail_db
        .query_all(
            "SELECT * FROM mail_domain_configs WHERE shop_id = ? AND email_status = 'VERIFIED' AND deleted_at_ms IS NULL ORDER BY updated_at_ms DESC LIMIT 1",
            vec![shop_id.into()],
        )
        .await?;
    if let Some(row) = res.rows.first() {
        let dom = decode_domain_row(row)?;
        return Ok(dom
            .default_from_email
            .unwrap_or_else(|| format!("support@{}", dom.host)));
    }
    Ok(DEFAULT_PLATFORM_SENDER.to_string())
}

pub async fn load_active_template(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    input: &DispatchTransactionalInput,
) -> Result<Option<NotificationTemplateDto>, EngineError> {
    let locale = input.locale_code.as_deref().unwrap_or("en-IN");
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM notification_templates
             WHERE shop_id = ? AND template_key = ? AND locale_code = ? AND channel = ? AND is_active = 1 LIMIT 1",
            vec![
                shop_id.into(),
                input.template_key.as_str().into(),
                locale.into(),
                input.channel.as_str().into(),
            ],
        )
        .await?;
    row.as_ref().map(decode_template_row).transpose()
}

pub async fn enforce_otp_rate_limit(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    recipient: &str,
    daily_limit: i64,
    now_ms: i64,
) -> Result<(), EngineError> {
    let r_hash = sha256_hex(canonicalize_email_key(recipient).as_bytes());
    let Some(row) = mail_db
        .query_one_opt(
            "SELECT last_sent_at_ms, window_start_ms, window_count FROM otp_rate_state WHERE shop_id = ? AND recipient_hash = ? LIMIT 1",
            vec![shop_id.into(), r_hash.into()],
        )
        .await?
    else {
        return Ok(());
    };
    let last = row.get("last_sent_at_ms").and_then(Value::as_i64).unwrap_or(0);
    let win_start = row.get("window_start_ms").and_then(Value::as_i64).unwrap_or(0);
    let win_count = row.get("window_count").and_then(Value::as_i64).unwrap_or(0);
    let elapsed = now_ms.saturating_sub(last);
    if elapsed < OTP_COOLDOWN_MS {
        let wait_secs = u64::try_from((OTP_COOLDOWN_MS - elapsed + 999) / 1000).unwrap_or(60);
        return Err(EngineError::RateLimited {
            retry_after_secs: wait_secs,
        });
    }
    if now_ms.saturating_sub(win_start) < OTP_DAILY_WINDOW_MS && win_count >= daily_limit {
        return Err(EngineError::RateLimited {
            retry_after_secs: 3600,
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn record_suppressed_notification(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    idem_key: &str,
    input: &DispatchTransactionalInput,
    recipient: &str,
    reason: &str,
    now_ms: i64,
) -> Result<NotificationRecordDto, EngineError> {
    let id = NotificationId::new();
    let masked = mask_recipient(recipient);
    let stmt = SqlStmt::new(
        "INSERT INTO notifications (
            id, shop_id, idempotency_key, lane, channel, provider, is_byo, credit_deducted,
            template_key, from_addr, to_masked, status, external_id, error_message, created_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, 0, 0, ?, ?, ?, 'SUPPRESSED', NULL, ?, ?)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            idem_key.into(),
            input.lane.as_str().into(),
            input.channel.as_str().into(),
            NotificationProviderKind::LocalStub.as_str().into(),
            input.template_key.as_str().into(),
            DEFAULT_PLATFORM_SENDER.into(),
            masked.as_str().into(),
            format!("Recipient suppressed ({reason})").into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("mailbox.notification.suppressed", json!({ "id": id.as_str() })),
        now_ms,
    )
    .await?;
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM notifications WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification".to_string(),
            id: id.as_str().to_string(),
        })?;
    decode_notification_row(&row)
}

pub fn guard_dispatch_actor(
    ctx: &RequestContext,
    input: &DispatchTransactionalInput,
) -> Result<(), EngineError> {
    match &ctx.actor {
        Actor::PlatformAdmin { .. } | Actor::SystemJob { .. } => Ok(()),
        Actor::PublishableStorefront { .. } => {
            let otp_tpl_ok = matches!(
                input.template_key.as_str(),
                "auth_login_otp" | "buyer_cod_otp" | "auth_password_reset"
            );
            let lane_ok = input.lane == NotificationLane::PlatformTransactional
                || (input.lane == NotificationLane::MerchantBranded && input.use_byo_if_configured);
            let ch_ok = matches!(
                input.channel,
                NotificationChannel::Email | NotificationChannel::Sms | NotificationChannel::Whatsapp
            );
            if input.is_otp && otp_tpl_ok && lane_ok && ch_ok {
                Ok(())
            } else {
                Err(EngineError::Forbidden {
                    resource: "notification".to_string(),
                    operation: "storefront_dispatch_denied".to_string(),
                })
            }
        }
        _ => guard_write(ctx, &ctx.shop_id, "notification", "dispatch"),
    }
}

pub fn validate_phone_basic(raw: &str) -> Result<String, EngineError> {
    storeos_kernel::security::sanitize::validate_e164_phone_basic(raw)
}

pub fn mask_recipient(raw: &str) -> String {
    if let Some((local, dom)) = raw.split_once('@') {
        let first = local.chars().next().unwrap_or('*');
        return format!("{first}***@{dom}");
    }
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let keep = digits.len().saturating_sub(4);
    let tail: String = digits.chars().skip(keep).collect();
    format!("****{tail}")
}
