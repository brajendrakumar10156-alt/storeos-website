//! Universal `CustomChannelBridge` Registry (Apps Script, WATI, Interakt, Gupshup, Webhook)
//! + India DLT / Meta WhatsApp Template Registry & 24-Hour Session Window Compliance Service.

use crate::decoders::{decode_bridge_row, decode_dlt_wa_template_row};
use crate::engine_sms_dlt::validate_dlt_template_vars;
use crate::errors::FailureCode;
use crate::inputs::{RegisterCustomBridgeInput, UpsertDltOrWaTemplateInput};
use crate::models::{
    BridgePresetKind, CustomChannelBridgeDto, DltAndWaTemplateDto, OrchestratorChannel,
    TemplateApprovalStatus,
};
use crate::validators::{
    validate_bcp47_locale, validate_bridge_headers, validate_bridge_url_and_preset,
};
use minijinja::Environment;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::security::sanitize::validate_e164_phone_basic;
use storeos_kernel::types::{CustomBridgeId, EngineError, RequestContext, ShopId, UlidId};
use storeos_mailbox::{MailboxService, NotificationProviderKind, UpsertProviderConfigInput};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, row_i64, row_opt_str,
    OutboxMutation,
};

pub const WHATSAPP_24H_WINDOW_MS: i64 = 86_400_000;

pub fn bridge_secret_aad(shop_id: &ShopId, bridge_id: &CustomBridgeId) -> String {
    format!("bridge:{}:{}", shop_id.as_str(), bridge_id.as_str())
}

fn validate_preset_channel_compat(
    preset: BridgePresetKind,
    channel: OrchestratorChannel,
) -> Result<(), EngineError> {
    let ok = match preset {
        BridgePresetKind::GoogleAppsScriptEmail | BridgePresetKind::BrevoRelay => {
            matches!(channel, OrchestratorChannel::Email | OrchestratorChannel::Webhook)
        }
        BridgePresetKind::WatiWhatsapp | BridgePresetKind::InteraktWhatsapp => {
            channel == OrchestratorChannel::Whatsapp
        }
        BridgePresetKind::GupshupSms | BridgePresetKind::Fast2SmsCustom => {
            channel == OrchestratorChannel::Sms
        }
        BridgePresetKind::GenericWebhook => matches!(
            channel,
            OrchestratorChannel::Email
                | OrchestratorChannel::Sms
                | OrchestratorChannel::Whatsapp
                | OrchestratorChannel::Webhook
        ),
    };
    if !ok {
        return Err(EngineError::Validation {
            code: "INVALID_BRIDGE_PRESET_CHANNEL",
            message: format!(
                "Bridge preset '{}' cannot target channel '{}'",
                preset.as_str(),
                channel.as_str()
            ),
        });
    }
    Ok(())
}

fn mailbox_bridge_provider_for_channel(
    channel: OrchestratorChannel,
) -> Result<NotificationProviderKind, EngineError> {
    match channel {
        OrchestratorChannel::Email => Ok(NotificationProviderKind::CustomEmailBridge),
        OrchestratorChannel::Sms => Ok(NotificationProviderKind::CustomSmsBridge),
        OrchestratorChannel::Whatsapp => Ok(NotificationProviderKind::CustomWhatsappBridge),
        OrchestratorChannel::Webhook => Ok(NotificationProviderKind::CustomEmailBridge),
        _ => Err(EngineError::Validation {
            code: "INVALID_BRIDGE_CHANNEL",
            message: "Custom bridge channel must be EMAIL, SMS, WHATSAPP, or WEBHOOK".into(),
        }),
    }
}

pub async fn register_custom_bridge(
    store_db: &dyn SqlStore,
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_seal_key: &storeos_kernel::types::SecretString,
    input: RegisterCustomBridgeInput,
    now_ms: i64,
) -> Result<CustomChannelBridgeDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "notification_bridge", "write")?;
    let name = require_non_empty(&input.name, "INVALID_BRIDGE_NAME", "name", 80)?;
    let safe_url = validate_bridge_url_and_preset(input.preset_kind, &input.endpoint_url)?;
    let clean_headers = validate_bridge_headers(&input.custom_headers)?;
    if let Some(ref auth_hdr) = input.auth_header_name {
        let _ = validate_bridge_headers(&[(auth_hdr.clone(), "ok".into())])?;
    }
    if let Some(ref hmac_hdr) = input.hmac_header_name {
        let _ = validate_bridge_headers(&[(hmac_hdr.clone(), "ok".into())])?;
    }
    if let Some(tpl) = input.payload_template.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mut mj = Environment::new();
        mj.set_recursion_limit(64);
        mj.add_template("check", tpl).map_err(|e| EngineError::Validation {
            code: "INVALID_BRIDGE_TEMPLATE",
            message: format!("Malformed bridge Jinja template: {e}"),
        })?;
    }
    if input.preset_kind == BridgePresetKind::GoogleAppsScriptEmail
        && input
            .body_auth_token_field
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return Err(EngineError::Validation {
            code: "APPS_SCRIPT_AUTH_REQUIRED",
            message: "GoogleAppsScriptEmail requires body_auth_token_field (e.g. 'secret') because Apps Script strips Authorization headers".into(),
        });
    }

    validate_preset_channel_compat(input.preset_kind, input.channel)?;
    let mailbox_prov = mailbox_bridge_provider_for_channel(input.channel)?;
    let hdrs_json =
        serde_json::to_string(&clean_headers).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let existing = store_db
        .query_one_opt(
            "SELECT * FROM custom_channel_bridges WHERE shop_id = ? AND LOWER(name) = LOWER(?) AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), name.as_str().into()],
        )
        .await?;

    let is_update = existing.is_some();
    let id = match &existing {
        Some(r) => storeos_mod_common::row_typed_id::<storeos_kernel::types::ids::CustomBridgeTag>(r, "id")?,
        None => CustomBridgeId::new(),
    };
    let aad = bridge_secret_aad(&ctx.shop_id, &id);
    let sealed_auth = if !input.auth_token.expose_secret().trim().is_empty() {
        seal_secret_v2(master_seal_key, &aad, &input.auth_token)?
    } else if let Some(prev_enc) = existing
        .as_ref()
        .and_then(|r| row_opt_str(r, "auth_secret_sealed"))
        .filter(|s| !s.is_empty())
    {
        prev_enc
    } else {
        return Err(EngineError::Validation {
            code: "BRIDGE_AUTH_TOKEN_REQUIRED",
            message: "Custom bridge auth_token is required".into(),
        });
    };

    if input.is_enabled
        && !input.auth_token.expose_secret().trim().is_empty()
        && let Some(mb_ch) = input.channel.to_mailbox_channel()
    {
        MailboxService::upsert_provider_config(
            mail_db,
            sink,
            ctx,
            master_seal_key,
            UpsertProviderConfigInput {
                provider: mailbox_prov,
                channel: mb_ch,
                is_byo: true,
                is_platform_lane: false,
                is_enabled: true,
                from_email: None,
                from_name: Some(name.clone()),
                region_or_endpoint: Some(safe_url.clone()),
                api_secret: Some(input.auth_token),
            },
            now_ms,
        )
        .await?;
    }

    let stmt = if let Some(prev) = existing {
        let ver = row_i64(&prev, "version")?;
        SqlStmt::new(
            "UPDATE custom_channel_bridges
             SET preset_kind = ?, channel = ?, mailbox_provider = ?, endpoint_url = ?,
                 auth_header_name = ?, hmac_header_name = ?, body_auth_token_field = ?,
                 custom_headers_json = ?, payload_template = ?, dlt_pe_id = ?, dlt_sender_id = ?,
                 dlt_template_id = ?, auth_secret_sealed = ?, is_enabled = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                input.preset_kind.as_str().into(),
                input.channel.as_str().into(),
                mailbox_prov.as_str().into(),
                safe_url.as_str().into(),
                input.auth_header_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.hmac_header_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.body_auth_token_field.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                hdrs_json.as_str().into(),
                input.payload_template.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.dlt_pe_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.dlt_sender_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.dlt_template_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                sealed_auth.as_str().into(),
                input.is_enabled.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&id).into(),
                ver.into(),
            ],
        )
    } else {
        SqlStmt::new(
            "INSERT INTO custom_channel_bridges (
                id, shop_id, name, preset_kind, channel, mailbox_provider, endpoint_url,
                auth_header_name, hmac_header_name, body_auth_token_field, custom_headers_json,
                payload_template, dlt_pe_id, dlt_sender_id, dlt_template_id, auth_secret_sealed,
                is_enabled, version, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                name.as_str().into(),
                input.preset_kind.as_str().into(),
                input.channel.as_str().into(),
                mailbox_prov.as_str().into(),
                safe_url.as_str().into(),
                input.auth_header_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.hmac_header_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.body_auth_token_field.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                hdrs_json.as_str().into(),
                input.payload_template.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.dlt_pe_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.dlt_sender_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.dlt_template_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                sealed_auth.as_str().into(),
                input.is_enabled.into(),
                now_ms.into(),
            ],
        )
    };
    let ev = OutboxMutation::named(
        "notification.bridge.upserted",
        json!({ "shop_id": ctx.shop_id.as_str(), "bridge_id": id.as_str(), "preset": input.preset_kind.as_str() }),
    );
    let batch_res = commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;
    if is_update && batch_res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent update on custom_channel_bridges".into(),
        });
    }
    let row = store_db
        .query_one_opt(
            "SELECT * FROM custom_channel_bridges WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "custom_channel_bridges".into(),
            id: id.as_str().to_string(),
        })?;
    decode_bridge_row(&row)
}

pub async fn list_custom_bridges(
    store_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<CustomChannelBridgeDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification_bridge", "read")?;
    let res = store_db
        .query_all(
            "SELECT * FROM custom_channel_bridges WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY updated_at_ms DESC LIMIT 50",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_bridge_row).collect()
}

pub async fn upsert_dlt_or_wa_template(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertDltOrWaTemplateInput,
    now_ms: i64,
) -> Result<DltAndWaTemplateDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    let tpl_key = require_non_empty(&input.template_key, "INVALID_TEMPLATE_KEY", "template_key", 80)?;
    let locale = validate_bcp47_locale(input.locale_code.as_deref())?;
    if input.channel == OrchestratorChannel::Sms {
        validate_dlt_template_vars(
            &input.body_text,
            input.pe_id.as_deref(),
            input.sender_id.as_deref(),
            &input.variables_sample,
        )?;
    }

    let id = UlidId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO notification_dlt_and_wa_templates (
            id, shop_id, template_key, locale_code, channel, pe_id, telemarketer_id, sender_id,
            dlt_template_id, dlt_category, body_text, wa_template_name, wa_category, approval_status, version, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)
         ON CONFLICT(shop_id, template_key, locale_code, channel) WHERE deleted_at_ms IS NULL DO UPDATE SET
            pe_id = excluded.pe_id,
            telemarketer_id = excluded.telemarketer_id,
            sender_id = excluded.sender_id,
            dlt_template_id = excluded.dlt_template_id,
            dlt_category = excluded.dlt_category,
            body_text = excluded.body_text,
            wa_template_name = excluded.wa_template_name,
            wa_category = excluded.wa_category,
            approval_status = excluded.approval_status,
            version = notification_dlt_and_wa_templates.version + 1,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            id.as_str().into(),
            (&ctx.shop_id).into(),
            tpl_key.as_str().into(),
            locale.as_str().into(),
            input.channel.as_str().into(),
            input.pe_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.telemarketer_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.sender_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.dlt_template_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.dlt_category.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.body_text.as_str().into(),
            input.wa_template_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.wa_category.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.approval_status.as_str().into(),
            now_ms.into(),
        ],
    );
    let ev = OutboxMutation::named(
        "notification.template_compliance.upserted",
        json!({ "shop_id": ctx.shop_id.as_str(), "template_key": tpl_key, "channel": input.channel.as_str() }),
    );
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;
    let row = store_db
        .query_one_opt(
            "SELECT * FROM notification_dlt_and_wa_templates
             WHERE shop_id = ? AND template_key = ? AND locale_code = ? AND channel = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), tpl_key.as_str().into(), locale.as_str().into(), input.channel.as_str().into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_dlt_and_wa_templates".into(),
            id: tpl_key,
        })?;
    decode_dlt_wa_template_row(&row)
}

pub async fn record_whatsapp_inbound_ping(
    store_db: &dyn SqlStore,
    shop_id: &ShopId,
    raw_phone: &str,
    now_ms: i64,
) -> Result<(), EngineError> {
    let e164 = validate_e164_phone_basic(raw_phone)?;
    let phone_hash = sha256_hex(e164.as_bytes());
    let expires_at = now_ms.saturating_add(WHATSAPP_24H_WINDOW_MS);
    store_db
        .exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO whatsapp_session_windows (shop_id, phone_sha256, last_inbound_at_ms, expires_at_ms)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(shop_id, phone_sha256) DO UPDATE SET
                last_inbound_at_ms = excluded.last_inbound_at_ms,
                expires_at_ms = excluded.expires_at_ms",
            vec![shop_id.into(), phone_hash.into(), now_ms.into(), expires_at.into()],
        )])
        .await?;
    Ok(())
}

/// Checks if a Meta WhatsApp send has an active 24h inbound customer session OR an `APPROVED` WA template.
pub async fn assert_whatsapp_window_or_template(
    store_db: &dyn SqlStore,
    shop_id: &ShopId,
    raw_phone: &str,
    template_key: &str,
    enforce_24h: bool,
    now_ms: i64,
) -> Result<Option<DltAndWaTemplateDto>, EngineError> {
    let e164 = validate_e164_phone_basic(raw_phone)?;
    if enforce_24h {
        let phone_hash = sha256_hex(e164.as_bytes());
        if let Some(row) = store_db
            .query_one_opt(
                "SELECT expires_at_ms FROM whatsapp_session_windows WHERE shop_id = ? AND phone_sha256 = ? LIMIT 1",
                vec![shop_id.into(), phone_hash.into()],
            )
            .await?
            && row_i64(&row, "expires_at_ms")? > now_ms
        {
            return Ok(None);
        }
    }

    if let Some(row) = store_db
        .query_one_opt(
            "SELECT * FROM notification_dlt_and_wa_templates
             WHERE shop_id = ? AND template_key = ? AND channel = 'WHATSAPP' AND approval_status = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![
                shop_id.into(),
                template_key.trim().into(),
                TemplateApprovalStatus::Approved.as_str().into(),
            ],
        )
        .await?
    {
        return Ok(Some(decode_dlt_wa_template_row(&row)?));
    }

    if enforce_24h {
        return Err(EngineError::Validation {
            code: "WHATSAPP_24H_WINDOW_CLOSED",
            message: format!(
                "{}: Outside 24h WhatsApp customer window without an APPROVED Meta template",
                FailureCode::Whatsapp24hWindowClosed.as_str()
            ),
        });
    }
    Ok(None)
}
