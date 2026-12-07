//! CRM Inbox Inbound MIME Ingestion (Auto-Submit loop blocker, Platform Gate,
//! Atomic Credit + `min_msg_charge_bytes` Fair-Use Meter, & Day-1 Forwarding Fallback).

use crate::aliases_service::{find_existing_thread_id, normalize_inbound_fields};
use crate::blob_vault::{
    build_worker_stream_path, prepare_mail_bundle_for_vault, MailBlobStore, MailBodyBundle,
};
use crate::decoders::{decode_message_row, decode_thread_row};
use crate::inputs::IngestInboundEmailInput;
use crate::mime_parser::{compute_thread_key, make_snippet_160};
use crate::models::IngestOutcome;
use crate::policy_service::ensure_mail_policy;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{Actor, EngineError, MailMessageId, MailThreadId, RequestContext, UlidId};
use storeos_mod_common::{
    commit_with_outbox, guard_write, sanitize_b2_object_key, OutboxMutation,
};

pub async fn ingest_inbound_email(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    vault: &dyn MailBlobStore,
    ctx: &RequestContext,
    input: IngestInboundEmailInput,
    now_ms: i64,
) -> Result<IngestOutcome, EngineError> {
    if !matches!(
        ctx.actor,
        Actor::PlatformAdmin { .. } | Actor::WebhookVerifier { .. } | Actor::SystemJob { .. }
    ) {
        guard_write(ctx, &ctx.shop_id, "mailbox_thread", "create")?;
    }

    let n = normalize_inbound_fields(&input)?;
    if n.is_auto {
        return Ok(IngestOutcome::AutoReplyLoopDropped {
            reason: "Auto-Submitted or bulk header blocked to prevent mail loop".to_string(),
        });
    }

    let mut clean_attach_keys = Vec::with_capacity(input.attachment_keys.len());
    for raw_k in &input.attachment_keys {
        let clean = sanitize_b2_object_key(raw_k)?;
        let _ = build_worker_stream_path(&ctx.shop_id, &clean)?;
        clean_attach_keys.push(clean);
    }

    let policy = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;
    if !policy.inbox_enabled {
        if policy.forwarding_enabled
            && let Some(target) = policy.forwarding_target_email
        {
            return Ok(IngestOutcome::ForwardedFallback {
                forward_to_email: target,
                reason: "inbox_disabled_day1_forwarding".to_string(),
            });
        }
        return Err(EngineError::Forbidden {
            resource: "mailbox:inbox".to_string(),
            operation: "inbox_disabled_by_platform".to_string(),
        });
    }

    let msg_id = MailMessageId::new();
    let headers_json = serde_json::to_string(&json!({
        "message_id": n.msg_id_hdr,
        "in_reply_to": n.in_reply_to,
        "references": n.refs,
    }))
    .unwrap_or_else(|_| "{}".to_string());
    let bundle = MailBodyBundle {
        body_text: n.text.clone(),
        body_html_sanitized: n.html_clean,
        raw_headers_json: headers_json,
    };
    let prepared =
        prepare_mail_bundle_for_vault(&ctx.shop_id, "messages", msg_id.as_str(), &bundle)?;
    let compressed_len = i64::try_from(prepared.compressed_bytes.len()).unwrap_or(i64::MAX);
    let raw_len = i64::try_from(prepared.raw_bytes).unwrap_or(i64::MAX);
    let charged_b2_bytes = compressed_len.max(policy.min_msg_charge_bytes);

    let quota_exceeded = policy.inbox_credits < 1
        || policy.used_b2_bytes.saturating_add(charged_b2_bytes) > policy.storage_quota_bytes
        || policy.stored_msg_count.saturating_add(1) > policy.max_stored_messages;
    if quota_exceeded {
        if policy.forwarding_fallback_on_exhausted
            && policy.forwarding_enabled
            && let Some(target) = policy.forwarding_target_email
        {
            return Ok(IngestOutcome::ForwardedFallback {
                forward_to_email: target,
                reason: if policy.inbox_credits < 1 {
                    "inbox_credits_exhausted".to_string()
                } else {
                    "inbox_quota_exceeded".to_string()
                },
            });
        }
        return Err(EngineError::Forbidden {
            resource: "mailbox:credits".to_string(),
            operation: "quota_or_credits_exhausted".to_string(),
        });
    }

    vault
        .put_compressed(&prepared.object_key, &prepared.compressed_bytes)
        .await?;

    let (thread_key, rfc_root) =
        compute_thread_key(&n.from, &n.subject, n.in_reply_to.as_deref(), &n.refs);
    let existing_thread_id = find_existing_thread_id(
        mail_db,
        &ctx.shop_id,
        &thread_key,
        n.in_reply_to.as_deref(),
        rfc_root.as_deref(),
    )
    .await?;
    let thread_id = existing_thread_id.unwrap_or_else(MailThreadId::new);
    let effective_rfc_root = rfc_root.or(n.msg_id_hdr.clone());
    let snippet = make_snippet_160(&n.text);
    let attach_json = serde_json::to_string(&clean_attach_keys)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let next_balance = policy.inbox_credits - 1;
    let ledger_id = UlidId::new();

    let stmts = vec![
        SqlStmt::new(
            "UPDATE store_mail_policies
             SET inbox_credits = inbox_credits - 1, used_b2_bytes = used_b2_bytes + ?,
                 stored_msg_count = stored_msg_count + 1, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND inbox_enabled = 1 AND inbox_credits >= 1
               AND used_b2_bytes + ? <= storage_quota_bytes
               AND stored_msg_count + 1 <= max_stored_messages",
            vec![
                charged_b2_bytes.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                charged_b2_bytes.into(),
            ],
        ),
        SqlStmt::new(
            "INSERT INTO mail_credit_ledger (id, shop_id, delta, balance_after, reason, reference_id, created_at_ms)
             VALUES (?, ?, -1, ?, 'INBOUND_MESSAGE', ?, ?)",
            vec![
                ledger_id.into(),
                (&ctx.shop_id).into(),
                next_balance.into(),
                msg_id.as_str().into(),
                now_ms.into(),
            ],
        ),
        SqlStmt::new(
            "INSERT INTO mail_threads (
                id, shop_id, thread_key, rfc_root_msg_id, customer_email, order_id,
                subject, snippet_160, status, assigned_staff_id, message_count, last_message_at_ms, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'OPEN', NULL, 1, ?, ?)
             ON CONFLICT(shop_id, thread_key) DO UPDATE SET
                snippet_160 = excluded.snippet_160,
                status = 'OPEN',
                order_id = COALESCE(mail_threads.order_id, excluded.order_id),
                message_count = mail_threads.message_count + 1,
                last_message_at_ms = excluded.last_message_at_ms",
            vec![
                (&thread_id).into(),
                (&ctx.shop_id).into(),
                thread_key.into(),
                effective_rfc_root.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                n.from.as_str().into(),
                n.order_ref.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                n.subject.as_str().into(),
                snippet.as_str().into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ),
        SqlStmt::new(
            "INSERT INTO mail_messages (
                id, shop_id, thread_id, direction, message_id_header, in_reply_to,
                from_addr, to_addr, subject, snippet_160, body_b2_key, body_sha256,
                compressed_bytes, raw_bytes, attachment_keys_json, credit_deducted, created_at_ms
             ) VALUES (?, ?, ?, 'INBOUND', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
            vec![
                (&msg_id).into(),
                (&ctx.shop_id).into(),
                (&thread_id).into(),
                n.msg_id_hdr.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                n.in_reply_to.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                n.from.as_str().into(),
                n.to.as_str().into(),
                n.subject.as_str().into(),
                snippet.into(),
                prepared.object_key.as_str().into(),
                prepared.sha256_hex.into(),
                compressed_len.into(),
                raw_len.into(),
                attach_json.into(),
                now_ms.into(),
            ],
        ),
    ];

    let batch_res = commit_with_outbox(
        mail_db,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "mailbox.inbound.ingested",
            json!({ "thread_id": thread_id.as_str(), "message_id": msg_id.as_str() }),
        ),
        now_ms,
    )
    .await;

    let Ok(results) = batch_res else {
        let _ = vault.delete_object(&prepared.object_key).await;
        return Err(batch_res.err().unwrap_or(EngineError::Conflict {
            message: "Inbound batch failed".to_string(),
        }));
    };
    if results.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        let _ = vault.delete_object(&prepared.object_key).await;
        return Err(EngineError::Conflict {
            message: "Concurrent inbox quota/credit race during inbound ingest".to_string(),
        });
    }

    let t_row = mail_db
        .query_one_opt(
            "SELECT * FROM mail_threads WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&thread_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_thread".to_string(),
            id: thread_id.as_str().to_string(),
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
        thread: Box::new(decode_thread_row(&t_row)?),
        message: Box::new(decode_message_row(&m_row)?),
        credit_deducted: 1,
        charged_b2_bytes,
    })
}
