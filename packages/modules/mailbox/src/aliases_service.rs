//! Branded Mail Alias Management (`support@domain.com`, Day-1 Forwarding) &
//! Normalized Inbound Field Extraction for `inbox_service`.

use crate::decoders::decode_alias_row;
use crate::domains_service::find_verified_domain_for_sender;
use crate::inputs::{IngestInboundEmailInput, UpsertMailAliasInput};
use crate::mime_parser::{
    detect_auto_submitted, extract_order_ref, parse_rfc5322_mime, sanitize_email_html_strict,
};
use crate::models::MailAliasDto;
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, MailAliasId, MailThreadId, RequestContext, ShopId};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, validate_email_basic,
    OutboxMutation,
};

pub async fn upsert_alias(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertMailAliasInput,
    now_ms: i64,
) -> Result<MailAliasDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "mail_domain", "update")?;
    let clean_alias = validate_email_basic(&input.alias_email, "INVALID_EMAIL")?;
    let _ = find_verified_domain_for_sender(mail_db, &ctx.shop_id, &clean_alias).await?;
    let display_name = require_non_empty(&input.display_name, "INVALID_DISPLAY_NAME", "display_name", 100)?;
    let forward_to = match input.forward_to_email {
        Some(ref raw) if !raw.trim().is_empty() => Some(validate_email_basic(raw, "INVALID_EMAIL")?),
        _ => None,
    };

    let existing = mail_db
        .query_one_opt(
            "SELECT id FROM mail_aliases WHERE shop_id = ? AND LOWER(alias_email) = LOWER(?) AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), clean_alias.as_str().into()],
        )
        .await?;
    let (id, is_insert) = match existing {
        Some(ref r) => {
            let s = r
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| EngineError::Permanent("Missing mail_alias id".to_string()))?;
            (MailAliasId::parse(s)?, false)
        }
        None => (MailAliasId::new(), true),
    };

    let stmt = if is_insert {
        SqlStmt::new(
            "INSERT INTO mail_aliases (id, shop_id, domain_id, alias_email, display_name, forward_to_email, auto_reply_text, is_enabled, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                input.domain_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                clean_alias.as_str().into(),
                display_name.into(),
                forward_to.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.auto_reply_text.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.is_enabled.into(),
                now_ms.into(),
            ],
        )
    } else {
        SqlStmt::new(
            "UPDATE mail_aliases SET domain_id = ?, display_name = ?, forward_to_email = ?, auto_reply_text = ?, is_enabled = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![
                input.domain_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                display_name.into(),
                forward_to.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.auto_reply_text.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.is_enabled.into(),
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
        OutboxMutation::named("mailbox.alias.upserted", json!({ "alias": clean_alias })),
        now_ms,
    )
    .await?;

    let row = mail_db
        .query_one_opt(
            "SELECT * FROM mail_aliases WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_alias".to_string(),
            id: id.as_str().to_string(),
        })?;
    decode_alias_row(&row)
}

pub async fn list_aliases(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<MailAliasDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mail_domain", "read")?;
    let res = mail_db
        .query_all(
            "SELECT * FROM mail_aliases WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY updated_at_ms DESC",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_alias_row).collect()
}

pub struct NormalizedInbound {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub msg_id_hdr: Option<String>,
    pub in_reply_to: Option<String>,
    pub refs: Vec<String>,
    pub is_auto: bool,
    pub text: String,
    pub html_clean: Option<String>,
    pub order_ref: Option<String>,
}

pub fn normalize_inbound_fields(input: &IngestInboundEmailInput) -> Result<NormalizedInbound, EngineError> {
    if let Some(raw) = &input.raw_mime_rfc5322 {
        let parsed = parse_rfc5322_mime(raw)?;
        let from = validate_email_basic(&parsed.from_email, "INVALID_EMAIL")?;
        let to = validate_email_basic(&parsed.to_email, "INVALID_EMAIL")?;
        let order_ref = input.order_id_hint.clone().or(parsed.detected_order_ref);
        return Ok(NormalizedInbound {
            from,
            to,
            subject: parsed.subject,
            msg_id_hdr: parsed.message_id_header,
            in_reply_to: parsed.in_reply_to,
            refs: parsed.references_ids,
            is_auto: parsed.is_auto_submitted,
            text: parsed.text_body,
            html_clean: parsed.html_sanitized,
            order_ref,
        });
    }
    let from = validate_email_basic(input.from_email.as_deref().unwrap_or(""), "INVALID_EMAIL")?;
    let to = validate_email_basic(input.to_email.as_deref().unwrap_or(""), "INVALID_EMAIL")?;
    let subj = input
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("(No subject)")
        .to_string();
    let is_auto = detect_auto_submitted(input.auto_submitted_header.as_deref(), None, None);
    let text = input.body_text.clone().unwrap_or_default();
    let html_clean = input.body_html.as_deref().map(sanitize_email_html_strict);
    let order_ref = input
        .order_id_hint
        .clone()
        .or_else(|| extract_order_ref(&subj))
        .or_else(|| extract_order_ref(&text));
    let refs = input
        .references_header
        .as_deref()
        .map(|s| s.split_whitespace().map(ToString::to_string).collect())
        .unwrap_or_default();
    Ok(NormalizedInbound {
        from,
        to,
        subject: subj,
        msg_id_hdr: input.message_id_header.clone(),
        in_reply_to: input.in_reply_to.clone(),
        refs,
        is_auto,
        text,
        html_clean,
        order_ref,
    })
}

pub async fn find_existing_thread_id(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    thread_key: &str,
    in_reply_to: Option<&str>,
    rfc_root: Option<&str>,
) -> Result<Option<MailThreadId>, EngineError> {
    if let Some(row) = mail_db
        .query_one_opt(
            "SELECT id FROM mail_threads WHERE shop_id = ? AND thread_key = ? LIMIT 1",
            vec![shop_id.into(), thread_key.into()],
        )
        .await?
        && let Some(s) = row.get("id").and_then(Value::as_str)
    {
        return Ok(Some(MailThreadId::parse(s)?));
    }
    for candidate in [rfc_root, in_reply_to].into_iter().flatten() {
        if let Some(row) = mail_db
            .query_one_opt(
                "SELECT id FROM mail_threads WHERE shop_id = ? AND LOWER(rfc_root_msg_id) = LOWER(?) LIMIT 1",
                vec![shop_id.into(), candidate.into()],
            )
            .await?
            && let Some(s) = row.get("id").and_then(Value::as_str)
        {
            return Ok(Some(MailThreadId::parse(s)?));
        }
    }
    Ok(None)
}
