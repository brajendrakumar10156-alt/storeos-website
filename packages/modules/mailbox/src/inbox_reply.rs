//! CRM Inbox Support Reply (`Re:` dedup, HMAC Reply-Bridge `Reply-To`,
//! BYO 0-credit bypass vs platform credit meter, B2 Vault compression & atomic rollback).

use crate::blob_vault::{
    build_worker_stream_path, prepare_mail_bundle_for_vault, MailBlobStore, MailBodyBundle,
};
use crate::decoders::{decode_message_row, decode_thread_row};
use crate::dispatch_helpers::resolve_provider_and_secret;
use crate::domains_service::{find_verified_domain_for_sender, DEFAULT_PLATFORM_MAIL_HOST};
use crate::inbox_bridge::{compute_reply_bridge_address, ensure_inbox_enabled};
use crate::inputs::{DispatchTransactionalInput, ReplyThreadInput};
use crate::mime_parser::{format_reply_subject, make_snippet_160, sanitize_email_html_strict};
use crate::models::{IngestOutcome, NotificationChannel, NotificationLane};
use crate::policy_service::ensure_mail_policy;
use crate::providers::traits::{
    prepare_provider_dispatch, DispatchEnvelope, NotificationHttpTransport,
};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, MailMessageId, RequestContext, SecretString, UlidId};
use storeos_mod_common::{
    commit_with_outbox, guard_write, sanitize_b2_object_key, validate_email_basic, OutboxMutation,
};

#[allow(clippy::too_many_arguments)]
pub async fn reply_to_thread(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    vault: &dyn MailBlobStore,
    transport: &dyn NotificationHttpTransport,
    platform_default_secret: Option<&SecretString>,
    master_seal_key: &SecretString,
    bridge_secret: &SecretString,
    ctx: &RequestContext,
    input: ReplyThreadInput,
    now_ms: i64,
) -> Result<IngestOutcome, EngineError> {
    guard_write(ctx, &ctx.shop_id, "mailbox_thread", "update")?;
    let policy = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;
    ensure_inbox_enabled(&policy)?;

    let t_row = mail_db
        .query_one_opt(
            "SELECT * FROM mail_threads WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&input.thread_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_thread".to_string(),
            id: input.thread_id.as_str().to_string(),
        })?;
    let thread = decode_thread_row(&t_row)?;
    let from_alias = validate_email_basic(&input.from_alias_email, "INVALID_EMAIL")?;
    let _ = find_verified_domain_for_sender(mail_db, &ctx.shop_id, &from_alias).await?;

    let mut clean_attach = Vec::with_capacity(input.attachment_keys.len());
    for raw_k in &input.attachment_keys {
        let clean = sanitize_b2_object_key(raw_k)?;
        let _ = build_worker_stream_path(&ctx.shop_id, &clean)?;
        clean_attach.push(clean);
    }

    let html_clean = input.body_html.as_deref().map(sanitize_email_html_strict);
    let subject = format_reply_subject(&thread.subject);
    let msg_id = MailMessageId::new();
    let msg_rfc_id = format!(
        "<{}.{}@{DEFAULT_PLATFORM_MAIL_HOST}>",
        msg_id.as_str(),
        ctx.shop_id.as_str()
    );
    let bridge_domain = input
        .reply_bridge_domain
        .as_deref()
        .unwrap_or(DEFAULT_PLATFORM_MAIL_HOST);
    let reply_to_bridge =
        compute_reply_bridge_address(bridge_secret, &ctx.shop_id, &thread.id, bridge_domain)?;

    let bundle = MailBodyBundle {
        body_text: input.body_text.clone(),
        body_html_sanitized: html_clean.clone(),
        raw_headers_json: json!({
            "message_id": msg_rfc_id,
            "in_reply_to": thread.rfc_root_msg_id,
            "reply_to": reply_to_bridge,
        })
        .to_string(),
    };
    let prepared =
        prepare_mail_bundle_for_vault(&ctx.shop_id, "messages", msg_id.as_str(), &bundle)?;
    let compressed_len = i64::try_from(prepared.compressed_bytes.len()).unwrap_or(i64::MAX);
    let raw_len = i64::try_from(prepared.raw_bytes).unwrap_or(i64::MAX);
    let charged_b2_bytes = compressed_len.max(policy.min_msg_charge_bytes);
    let credit_cut: i64 = if input.use_byo_provider { 0 } else { 1 };

    if policy.inbox_credits < credit_cut
        || policy.used_b2_bytes.saturating_add(charged_b2_bytes) > policy.storage_quota_bytes
        || policy.stored_msg_count.saturating_add(1) > policy.max_stored_messages
    {
        return Err(EngineError::Forbidden {
            resource: "mailbox:credits".to_string(),
            operation: "insufficient_credits_or_quota".to_string(),
        });
    }

    let synth_req = DispatchTransactionalInput {
        idempotency_key: format!("reply:{}", msg_id.as_str()),
        lane: NotificationLane::MerchantInbox,
        channel: NotificationChannel::Email,
        preferred_provider: None,
        use_byo_if_configured: input.use_byo_provider,
        to_recipient: thread.customer_email.clone(),
        template_key: "support_reply".to_string(),
        locale_code: None,
        variables: Map::new(),
        from_email_override: Some(from_alias.clone()),
        reply_to_override: Some(reply_to_bridge.clone()),
        is_otp: false,
        attachments: Vec::new(),
    };
    let (provider_kind, _is_byo, secret_plain, _pf, prov_name, region) =
        resolve_provider_and_secret(
            mail_db,
            &ctx.shop_id,
            &synth_req,
            platform_default_secret,
            master_seal_key,
        )
        .await?;

    let env = DispatchEnvelope {
        idempotency_key: synth_req.idempotency_key,
        from_email: from_alias.clone(),
        from_name: prov_name,
        to_recipient: thread.customer_email.clone(),
        reply_to: Some(reply_to_bridge),
        subject: subject.clone(),
        html_body: html_clean.unwrap_or_else(|| format!("<p>{}</p>", input.body_text)),
        text_body: input.body_text.clone(),
        in_reply_to: thread.rfc_root_msg_id.clone(),
        references_header: thread.rfc_root_msg_id.clone(),
        template_key: "support_reply".to_string(),
        region_or_endpoint: region,
        variables: Map::new(),
        extra_headers: Vec::new(),
        inline_attachments: Vec::new(),
        dlt_meta: None,
        wa_template: None,
        custom_bridge: None,
    };
    let http_req = prepare_provider_dispatch(provider_kind, secret_plain.expose_secret(), &env, now_ms)?;
    let (status_code, _) = transport.execute_json(http_req).await?;
    if !(200..300).contains(&status_code) {
        return Err(EngineError::Transient(format!(
            "Support reply transport failed with HTTP {status_code}"
        )));
    }

    vault
        .put_compressed(&prepared.object_key, &prepared.compressed_bytes)
        .await?;

    let snippet = make_snippet_160(&input.body_text);
    let attach_json = serde_json::to_string(&clean_attach)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let mut stmts = vec![SqlStmt::new(
        "UPDATE store_mail_policies
         SET inbox_credits = inbox_credits - ?, used_b2_bytes = used_b2_bytes + ?,
             stored_msg_count = stored_msg_count + 1, version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND inbox_enabled = 1 AND inbox_credits >= ?
           AND used_b2_bytes + ? <= storage_quota_bytes
           AND stored_msg_count + 1 <= max_stored_messages",
        vec![
            credit_cut.into(),
            charged_b2_bytes.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            credit_cut.into(),
            charged_b2_bytes.into(),
        ],
    )];
    if credit_cut > 0 {
        stmts.push(SqlStmt::new(
            "INSERT INTO mail_credit_ledger (id, shop_id, delta, balance_after, reason, reference_id, created_at_ms)
             VALUES (?, ?, -1, ?, 'SUPPORT_REPLY', ?, ?)",
            vec![
                UlidId::new().into(),
                (&ctx.shop_id).into(),
                (policy.inbox_credits - 1).into(),
                msg_id.as_str().into(),
                now_ms.into(),
            ],
        ));
    }
    stmts.push(SqlStmt::new(
        "UPDATE mail_threads SET snippet_160 = ?, message_count = message_count + 1, last_message_at_ms = ?
         WHERE shop_id = ? AND id = ?",
        vec![snippet.as_str().into(), now_ms.into(), (&ctx.shop_id).into(), (&thread.id).into()],
    ));
    stmts.push(SqlStmt::new(
        "INSERT INTO mail_messages (
            id, shop_id, thread_id, direction, message_id_header, in_reply_to,
            from_addr, to_addr, subject, snippet_160, body_b2_key, body_sha256,
            compressed_bytes, raw_bytes, attachment_keys_json, credit_deducted, created_at_ms
         ) VALUES (?, ?, ?, 'OUTBOUND', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&msg_id).into(),
            (&ctx.shop_id).into(),
            (&thread.id).into(),
            msg_rfc_id.into(),
            thread.rfc_root_msg_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            from_alias.into(),
            thread.customer_email.as_str().into(),
            subject.into(),
            snippet.into(),
            prepared.object_key.as_str().into(),
            prepared.sha256_hex.into(),
            compressed_len.into(),
            raw_len.into(),
            attach_json.into(),
            credit_cut.into(),
            now_ms.into(),
        ],
    ));

    let mutation = OutboxMutation::from_event(DomainEvent::MailReplyQueued {
        shop_id: ctx.shop_id.clone(),
        thread_id: thread.id.clone(),
    })?;
    let batch_res = commit_with_outbox(mail_db, sink, ctx, stmts, mutation, now_ms).await;
    let Ok(results) = batch_res else {
        let _ = vault.delete_object(&prepared.object_key).await;
        return Err(batch_res.err().unwrap_or(EngineError::Conflict {
            message: "Reply persistence failed".to_string(),
        }));
    };
    if results.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        let _ = vault.delete_object(&prepared.object_key).await;
        return Err(EngineError::Conflict {
            message: "Concurrent inbox quota/credit race during reply".to_string(),
        });
    }

    let u_thread = mail_db
        .query_one_opt(
            "SELECT * FROM mail_threads WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&thread.id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_thread".to_string(),
            id: thread.id.as_str().to_string(),
        })?;
    let m_row = mail_db
        .query_one_opt(
            "SELECT * FROM mail_messages WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&msg_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_message".to_string(),
            id: msg_id.as_str().to_string(),
        })?;
    Ok(IngestOutcome::StoredInVault {
        thread: Box::new(decode_thread_row(&u_thread)?),
        message: Box::new(decode_message_row(&m_row)?),
        credit_deducted: credit_cut,
        charged_b2_bytes,
    })
}
