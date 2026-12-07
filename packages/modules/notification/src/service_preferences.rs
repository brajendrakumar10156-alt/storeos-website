//! Customer Opt-Out Preferences, Phone Suppressions, Canonical Email Matching,
//! and RFC 8058 POST-Only One-Click Unsubscribe (`service_preferences.rs`).

use crate::decoders_ops::{decode_phone_suppression_row, decode_preference_row};
use crate::engine_quiet_hours::parse_timezone_offset_secs;
use crate::models::OrchestratorChannel;
use crate::models_ops::{NotificationPreferenceDto, PhoneSuppressionDto};
use crate::validators::validate_bcp47_locale;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use constant_time_eq::constant_time_eq;
use serde_json::json;
use std::str::FromStr;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::security::hmac::{compute_hmac_sha256_hex, sha256_hex};
use storeos_kernel::security::sanitize::{canonicalize_email_key, validate_e164_phone_basic, validate_public_https_url};
use storeos_kernel::types::{
    Actor, CustomerId, EngineError, NotificationPrefId, PhoneSuppressionId, RequestContext,
    SecretString, ShopId,
};
use storeos_mailbox::SuppressionReason;
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, validate_email_basic,
    OutboxMutation,
};

pub fn canonical_pref_target(channel: OrchestratorChannel, raw: &str) -> Result<String, EngineError> {
    match channel {
        OrchestratorChannel::Email => Ok(canonicalize_email_key(&validate_email_basic(
            raw,
            "INVALID_EMAIL",
        )?)),
        OrchestratorChannel::Sms | OrchestratorChannel::Whatsapp => validate_e164_phone_basic(raw),
        _ => Ok(
            require_non_empty(raw, "INVALID_PREF_TARGET", "target_recipient", 256)?
                .to_ascii_lowercase(),
        ),
    }
}

pub async fn upsert_notification_preference(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: crate::inputs::UpsertPreferenceInput,
    now_ms: i64,
) -> Result<NotificationPreferenceDto, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    match &ctx.actor {
        Actor::PlatformAdmin { .. } | Actor::SystemJob { .. } => {}
        Actor::PublishableStorefront {
            customer_id: Some(cid),
            ..
        } if input.customer_id.as_ref() == Some(cid) => {}
        _ => guard_write(ctx, &ctx.shop_id, "notification", "write")?,
    }
    upsert_pref_internal(store_db, sink, ctx, input, "PREFERENCE_API", now_ms).await
}

async fn upsert_pref_internal(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: crate::inputs::UpsertPreferenceInput,
    source: &str,
    now_ms: i64,
) -> Result<NotificationPreferenceDto, EngineError> {
    let canon = canonical_pref_target(input.channel, &input.target_recipient)?;
    let recip_hash = sha256_hex(canon.as_bytes());
    let topic = require_non_empty(&input.topic_key, "INVALID_TOPIC_KEY", "topic_key", 64)?;
    let locale = validate_bcp47_locale(input.locale_code.as_deref())?;
    let tz = input
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Asia/Kolkata");
    let _ = parse_timezone_offset_secs(tz, now_ms)?;

    let id = NotificationPrefId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO notification_preferences (
            id, shop_id, customer_id, recipient_sha256, channel, topic_key, opted_in,
            locale_code, timezone, updated_source, version, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)
         ON CONFLICT(shop_id, recipient_sha256, channel, topic_key) DO UPDATE SET
            customer_id = COALESCE(excluded.customer_id, notification_preferences.customer_id),
            opted_in = excluded.opted_in,
            locale_code = excluded.locale_code,
            timezone = excluded.timezone,
            updated_source = excluded.updated_source,
            version = notification_preferences.version + 1,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            input.customer_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            recip_hash.as_str().into(),
            input.channel.as_str().into(),
            topic.as_str().into(),
            input.opted_in.into(),
            locale.as_str().into(),
            tz.into(),
            source.into(),
            now_ms.into(),
        ],
    );
    let event = if let Some(cid) = input.customer_id {
        OutboxMutation::from_event(DomainEvent::NotificationConsentChanged {
            shop_id: ctx.shop_id.clone(),
            customer_id: cid,
            channel: input.channel.as_str().to_string(),
            opted_in: input.opted_in,
        })?
    } else {
        OutboxMutation::named(
            "notification.consent_changed",
            json!({
                "shop_id": ctx.shop_id.as_str(),
                "channel": input.channel.as_str(),
                "topic_key": topic,
                "opted_in": input.opted_in
            }),
        )
    };
    commit_with_outbox(store_db, sink, ctx, vec![stmt], event, now_ms).await?;

    let row = store_db
        .query_one_opt(
            "SELECT * FROM notification_preferences
             WHERE shop_id = ? AND recipient_sha256 = ? AND channel = ? AND topic_key = ? LIMIT 1",
            vec![
                (&ctx.shop_id).into(),
                recip_hash.as_str().into(),
                input.channel.as_str().into(),
                topic.as_str().into(),
            ],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_preferences".into(),
            id: id.as_str().to_string(),
        })?;
    decode_preference_row(&row)
}

pub fn sign_unsubscribe_token(
    hmac_secret: &SecretString,
    shop_id: &ShopId,
    recipient: &str,
    channel: OrchestratorChannel,
    topic_key: &str,
    exp_ms: i64,
) -> String {
    let canon = canonical_pref_target(channel, recipient).unwrap_or_else(|_| recipient.trim().to_ascii_lowercase());
    let payload = format!(
        "{}|{}|{}|{}|{}",
        shop_id.as_str(),
        canon,
        channel.as_str(),
        topic_key.trim(),
        exp_ms
    );
    let encoded = URL_SAFE_NO_PAD.encode(payload.as_bytes());
    let sig = compute_hmac_sha256_hex(hmac_secret.expose_secret().as_bytes(), encoded.as_bytes())
        .unwrap_or_default();
    format!("{encoded}.{sig}")
}

pub fn build_list_unsubscribe_headers(
    base_url: &str,
    hmac_secret: &SecretString,
    shop_id: &ShopId,
    recipient: &str,
    channel: OrchestratorChannel,
    topic_key: &str,
    exp_ms: i64,
) -> Result<Vec<(String, String)>, EngineError> {
    let safe_base = validate_public_https_url(base_url)?;
    let trimmed_base = safe_base.trim_end_matches('/');
    let token = sign_unsubscribe_token(hmac_secret, shop_id, recipient, channel, topic_key, exp_ms);
    Ok(vec![
        (
            "List-Unsubscribe".to_string(),
            format!("<{trimmed_base}/notifications/unsubscribe?token={token}>"),
        ),
        (
            "List-Unsubscribe-Post".to_string(),
            "List-Unsubscribe=One-Click".to_string(),
        ),
    ])
}

/// RFC 8058 One-Click Unsubscribe: strictly rejects GET/HEAD scanner prefetches; only POST mutates opt-out!
pub async fn handle_rfc8058_unsubscribe(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    hmac_secret: &SecretString,
    http_method: &str,
    token: &str,
    now_ms: i64,
) -> Result<NotificationPreferenceDto, EngineError> {
    if !http_method.trim().eq_ignore_ascii_case("POST") {
        return Err(EngineError::Validation {
            code: "UNSUBSCRIBE_REQUIRES_POST",
            message: "RFC 8058 one-click unsubscribe requires HTTP POST; GET requests are ignored to stop scanner prefetches".into(),
        });
    }
    let (encoded, sig_hex) = token.trim().split_once('.').ok_or_else(|| EngineError::Validation {
        code: "INVALID_UNSUBSCRIBE_TOKEN",
        message: "Malformed unsubscribe token".into(),
    })?;
    let expected_sig =
        compute_hmac_sha256_hex(hmac_secret.expose_secret().as_bytes(), encoded.as_bytes())?;
    if sig_hex.is_empty() || !constant_time_eq(expected_sig.as_bytes(), sig_hex.as_bytes()) {
        return Err(EngineError::Unauthorized("Invalid unsubscribe signature".into()));
    }
    let decoded = URL_SAFE_NO_PAD
        .decode(encoded.as_bytes())
        .map_err(|_| EngineError::Validation {
            code: "INVALID_UNSUBSCRIBE_TOKEN",
            message: "Corrupted unsubscribe token encoding".into(),
        })?;
    let text = String::from_utf8(decoded).map_err(|_| EngineError::Validation {
        code: "INVALID_UNSUBSCRIBE_TOKEN",
        message: "Non-UTF8 unsubscribe payload".into(),
    })?;
    let parts: Vec<&str> = text.split('|').collect();
    let (Some(tok_shop), Some(canon_rec), Some(ch_s), Some(topic), Some(exp_s)) = (
        parts.first(),
        parts.get(1),
        parts.get(2),
        parts.get(3),
        parts.get(4),
    ) else {
        return Err(EngineError::Validation {
            code: "INVALID_UNSUBSCRIBE_TOKEN",
            message: "Incomplete unsubscribe payload".into(),
        });
    };
    if *tok_shop != ctx.shop_id.as_str() {
        return Err(EngineError::Forbidden {
            resource: "notification_preferences".into(),
            operation: "cross_tenant_unsubscribe".into(),
        });
    }
    let exp_ms = exp_s.parse::<i64>().map_err(|_| EngineError::Validation {
        code: "INVALID_UNSUBSCRIBE_TOKEN",
        message: "Invalid expiry timestamp in unsubscribe token".into(),
    })?;
    if now_ms > exp_ms {
        return Err(EngineError::Unauthorized("Unsubscribe token expired".into()));
    }
    let channel = OrchestratorChannel::from_str(ch_s).map_err(|_| EngineError::Validation {
        code: "INVALID_UNSUBSCRIBE_TOKEN",
        message: "Invalid channel in unsubscribe token".into(),
    })?;
    let existing_cid = store_db
        .query_one_opt(
            "SELECT customer_id FROM notification_preferences
             WHERE shop_id = ? AND recipient_sha256 = ? AND channel = ? AND topic_key = ? LIMIT 1",
            vec![
                (&ctx.shop_id).into(),
                sha256_hex(canon_rec.as_bytes()).as_str().into(),
                channel.as_str().into(),
                (*topic).into(),
            ],
        )
        .await?
        .and_then(|r| storeos_mod_common::row_opt_typed_id::<storeos_kernel::types::ids::CustomerTag>(&r, "customer_id").ok().flatten());

    upsert_pref_internal(
        store_db,
        sink,
        ctx,
        crate::inputs::UpsertPreferenceInput {
            customer_id: existing_cid.or(Some(CustomerId::new())),
            target_recipient: (*canon_rec).to_string(),
            channel,
            topic_key: (*topic).to_string(),
            opted_in: false,
            locale_code: None,
            timezone: None,
        },
        "RFC8058_POST",
        now_ms,
    )
    .await
}

#[derive(Debug, Clone)]
pub struct RecordPhoneSuppressionInput<'a> {
    pub raw_phone: &'a str,
    pub reason: SuppressionReason,
    pub source_provider: &'a str,
    pub detail: Option<&'a str>,
}

pub async fn record_phone_suppression(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RecordPhoneSuppressionInput<'_>,
    now_ms: i64,
) -> Result<PhoneSuppressionDto, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(
        ctx.actor,
        Actor::PlatformAdmin { .. } | Actor::SystemJob { .. } | Actor::WebhookVerifier { .. }
    ) {
        guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    }
    let e164 = validate_e164_phone_basic(input.raw_phone)?;
    let phone_hash = sha256_hex(e164.as_bytes());
    let id = PhoneSuppressionId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO phone_suppressions (id, shop_id, phone_e164, phone_sha256, reason, source_provider, detail, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(shop_id, phone_sha256) DO UPDATE SET
            reason = excluded.reason,
            source_provider = excluded.source_provider,
            detail = COALESCE(excluded.detail, phone_suppressions.detail)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            e164.as_str().into(),
            phone_hash.as_str().into(),
            input.reason.as_str().into(),
            input.source_provider.trim().into(),
            input
                .detail
                .map(|s| s.chars().take(200).collect::<String>())
                .map(Into::into)
                .unwrap_or(SqlValue::Null),
            now_ms.into(),
        ],
    );
    let ev = OutboxMutation::named(
        "notification.phone_suppressed",
        json!({ "shop_id": ctx.shop_id.as_str(), "reason": input.reason.as_str() }),
    );
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;

    let row = store_db
        .query_one_opt(
            "SELECT * FROM phone_suppressions WHERE shop_id = ? AND phone_sha256 = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), phone_hash.as_str().into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "phone_suppressions".into(),
            id: id.as_str().to_string(),
        })?;
    decode_phone_suppression_row(&row)
}

pub async fn list_phone_suppressions(
    store_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<PhoneSuppressionDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification", "read")?;
    let res = store_db
        .query_all(
            "SELECT * FROM phone_suppressions WHERE shop_id = ? ORDER BY created_at_ms DESC LIMIT 200",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_phone_suppression_row).collect()
}
