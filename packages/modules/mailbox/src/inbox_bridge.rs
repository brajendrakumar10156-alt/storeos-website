//! HMAC Masked Reply-Bridge (`reply+{thread_id}.{sig16}@...`), Inbox thread listing,
//! hydrated B2 body loading (`lz4_flex` + SHA-256 check), and 90-day `.ndjson.lz4` B2 archival.

use crate::blob_vault::{
    build_private_mail_b2_key, build_worker_stream_path, fetch_and_unseal_mail_bundle,
    MailBlobStore,
};
use crate::decoders::{decode_message_row, decode_thread_row};
use crate::inputs::UpdateThreadStatusInput;
use crate::models::{
    HydratedMailMessageDto, MailThreadDto, MailThreadStatus, StoreMailPolicyDto,
};
use crate::policy_service::ensure_mail_policy;
use lz4_flex::compress_prepend_size;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::hmac::{compute_hmac_sha256_hex, constant_time_eq, sha256_hex};
use storeos_kernel::types::{Actor, EngineError, MailThreadId, RequestContext, SecretString, ShopId, UlidId};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

pub fn ensure_inbox_enabled(policy: &StoreMailPolicyDto) -> Result<(), EngineError> {
    if policy.inbox_enabled {
        Ok(())
    } else {
        Err(EngineError::Forbidden {
            resource: "mailbox:inbox".to_string(),
            operation: "inbox_disabled_by_platform".to_string(),
        })
    }
}

/// Computes tamper-proof HMAC reply address `reply+{thread_id}.{sig16}@{domain}`.
pub fn compute_reply_bridge_address(
    bridge_secret: &SecretString,
    shop_id: &ShopId,
    thread_id: &MailThreadId,
    bridge_domain: &str,
) -> Result<String, EngineError> {
    let msg = format!("{}:{}", shop_id.as_str(), thread_id.as_str());
    let hex_sig = compute_hmac_sha256_hex(bridge_secret.expose_secret().as_bytes(), msg.as_bytes())?;
    let sig16: String = hex_sig.chars().take(16).collect();
    let dom = bridge_domain.trim().to_ascii_lowercase();
    if dom.is_empty() || !dom.contains('.') {
        return Err(EngineError::Validation {
            code: "INVALID_BRIDGE_DOMAIN",
            message: "Invalid Reply-Bridge domain".to_string(),
        });
    }
    Ok(format!("reply+{}.{sig16}@{dom}", thread_id.as_str()))
}

/// Verifies `reply+{thread_id}.{sig16}@...` in constant time, rejecting forged thread IDs!
pub fn verify_reply_bridge_address(
    bridge_secret: &SecretString,
    shop_id: &ShopId,
    to_addr: &str,
) -> Result<MailThreadId, EngineError> {
    let (local, _) = to_addr
        .trim()
        .split_once('@')
        .ok_or_else(|| EngineError::Unauthorized("Malformed Reply-Bridge address".to_string()))?;
    let rest = local
        .strip_prefix("reply+")
        .ok_or_else(|| EngineError::Unauthorized("Missing Reply-Bridge prefix".to_string()))?;
    let (tid_raw, got_sig) = rest
        .split_once('.')
        .ok_or_else(|| EngineError::Unauthorized("Malformed Reply-Bridge signature".to_string()))?;
    let tid = MailThreadId::parse(tid_raw)?;
    let msg = format!("{}:{}", shop_id.as_str(), tid.as_str());
    let expected_hex =
        compute_hmac_sha256_hex(bridge_secret.expose_secret().as_bytes(), msg.as_bytes())?;
    let expected16: String = expected_hex.chars().take(16).collect();
    if !constant_time_eq(expected16.as_bytes(), got_sig.to_ascii_lowercase().as_bytes()) {
        return Err(EngineError::Unauthorized(
            "Reply-Bridge HMAC signature mismatch".to_string(),
        ));
    }
    Ok(tid)
}

pub async fn list_threads(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
    status_filter: Option<MailThreadStatus>,
    limit: i64,
    now_ms: i64,
) -> Result<Vec<MailThreadDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mailbox_thread", "read")?;
    let policy = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;
    ensure_inbox_enabled(&policy)?;
    let clamped = limit.clamp(1, 200);
    let res = if let Some(st) = status_filter {
        mail_db
            .query_all(
                "SELECT * FROM mail_threads WHERE shop_id = ? AND status = ? ORDER BY last_message_at_ms DESC LIMIT ?",
                vec![(&ctx.shop_id).into(), st.as_str().into(), clamped.into()],
            )
            .await?
    } else {
        mail_db
            .query_all(
                "SELECT * FROM mail_threads WHERE shop_id = ? ORDER BY last_message_at_ms DESC LIMIT ?",
                vec![(&ctx.shop_id).into(), clamped.into()],
            )
            .await?
    };
    res.rows.iter().map(decode_thread_row).collect()
}

pub async fn get_thread_messages_hydrated(
    mail_db: &dyn SqlStore,
    vault: &dyn MailBlobStore,
    ctx: &RequestContext,
    thread_id: &MailThreadId,
    now_ms: i64,
) -> Result<Vec<HydratedMailMessageDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mailbox_thread", "read")?;
    let policy = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;
    ensure_inbox_enabled(&policy)?;

    let res = mail_db
        .query_all(
            "SELECT * FROM mail_messages WHERE shop_id = ? AND thread_id = ? ORDER BY created_at_ms ASC LIMIT 200",
            vec![(&ctx.shop_id).into(), thread_id.into()],
        )
        .await?;

    let mut out = Vec::with_capacity(res.rows.len());
    for r in &res.rows {
        let meta = decode_message_row(r)?;
        let bundle =
            fetch_and_unseal_mail_bundle(vault, &ctx.shop_id, &meta.body_b2_key, &meta.body_sha256)
                .await?;
        let mut streams = Vec::with_capacity(meta.attachment_keys.len());
        for k in &meta.attachment_keys {
            streams.push(build_worker_stream_path(&ctx.shop_id, k)?);
        }
        out.push(HydratedMailMessageDto {
            meta,
            body_text: bundle.body_text,
            body_html_sanitized: bundle.body_html_sanitized,
            attachment_stream_paths: streams,
        });
    }
    Ok(out)
}

pub async fn update_thread_status(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpdateThreadStatusInput,
    now_ms: i64,
) -> Result<MailThreadDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "mailbox_thread", "update")?;
    let policy = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;
    ensure_inbox_enabled(&policy)?;

    let res = mail_db
        .query_one_opt(
            "SELECT * FROM mail_threads WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&input.thread_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_thread".to_string(),
            id: input.thread_id.as_str().to_string(),
        })?;
    let cur = decode_thread_row(&res)?;

    let stmt = SqlStmt::new(
        "UPDATE mail_threads SET status = ?, assigned_staff_id = ? WHERE shop_id = ? AND id = ?",
        vec![
            input.status.as_str().into(),
            input.assigned_staff_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            (&ctx.shop_id).into(),
            (&cur.id).into(),
        ],
    );
    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "mailbox.thread.status_updated",
            json!({ "thread_id": cur.id.as_str(), "status": input.status.as_str() }),
        ),
        now_ms,
    )
    .await?;

    let updated = mail_db
        .query_one_opt(
            "SELECT * FROM mail_threads WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&cur.id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_thread".to_string(),
            id: cur.id.as_str().to_string(),
        })?;
    decode_thread_row(&updated)
}

/// Compacts old `CLOSED` threads (`> 90 days`) into an `.ndjson.lz4` cold B2 archive and prunes hot D1 rows!
pub async fn archive_closed_threads_to_b2(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    vault: &dyn MailBlobStore,
    ctx: &RequestContext,
    older_than_ms: i64,
    now_ms: i64,
) -> Result<usize, EngineError> {
    if !matches!(ctx.actor, Actor::SystemJob { .. } | Actor::PlatformAdmin { .. }) {
        guard_write(ctx, &ctx.shop_id, "mailbox_thread", "update")?;
    }
    let old_threads = mail_db
        .query_all(
            "SELECT * FROM mail_threads WHERE shop_id = ? AND status = 'CLOSED' AND last_message_at_ms < ? LIMIT 20",
            vec![(&ctx.shop_id).into(), older_than_ms.into()],
        )
        .await?;
    if old_threads.rows.is_empty() {
        return Ok(0);
    }

    let mut ndjson = String::new();
    let mut thread_ids = Vec::new();
    let mut keys_to_delete = Vec::new();
    let mut total_msgs: i64 = 0;
    let mut archived_b2_bytes: i64 = 0;

    for t_row in &old_threads.rows {
        let t = decode_thread_row(t_row)?;
        let msgs = mail_db
            .query_all(
                "SELECT * FROM mail_messages WHERE shop_id = ? AND thread_id = ? ORDER BY created_at_ms ASC",
                vec![(&ctx.shop_id).into(), (&t.id).into()],
            )
            .await?;
        for m_row in &msgs.rows {
            let m = decode_message_row(m_row)?;
            let bundle =
                fetch_and_unseal_mail_bundle(vault, &ctx.shop_id, &m.body_b2_key, &m.body_sha256)
                    .await?;
            let line = serde_json::to_string(&json!({
                "thread": t,
                "message": m,
                "bundle": bundle,
            }))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
            ndjson.push_str(&line);
            ndjson.push('\n');
            archived_b2_bytes = archived_b2_bytes.saturating_add(m.compressed_bytes.max(0));
            keys_to_delete.push(m.body_b2_key);
            keys_to_delete.extend(m.attachment_keys);
            total_msgs += 1;
        }
        thread_ids.push(t.id);
    }

    let archive_id = UlidId::new();
    let archive_key = build_private_mail_b2_key(&ctx.shop_id, "archives", archive_id.as_str())?;
    let compressed = compress_prepend_size(ndjson.as_bytes());
    let archive_sha = sha256_hex(&compressed);
    vault.put_compressed(&archive_key, &compressed).await?;

    let archive_compressed_i64 = i64::try_from(compressed.len()).unwrap_or(0);
    let mut stmts = vec![SqlStmt::new(
        "INSERT INTO mail_vault_archives (id, shop_id, archive_b2_key, archive_sha256, thread_count, compressed_bytes, cutoff_ms, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&archive_id).into(),
            (&ctx.shop_id).into(),
            archive_key.as_str().into(),
            archive_sha.into(),
            i64::try_from(thread_ids.len()).unwrap_or(0).into(),
            archive_compressed_i64.into(),
            older_than_ms.into(),
            now_ms.into(),
        ],
    )];
    for chunk in thread_ids.chunks(50) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
        params.push((&ctx.shop_id).into());
        for tid in chunk {
            params.push(tid.into());
        }
        stmts.push(SqlStmt::new(
            format!("DELETE FROM mail_messages WHERE shop_id = ? AND thread_id IN ({ph})"),
            params.clone(),
        ));
        stmts.push(SqlStmt::new(
            format!("UPDATE mail_threads SET status = 'ARCHIVED' WHERE shop_id = ? AND id IN ({ph})"),
            params,
        ));
    }
    stmts.push(SqlStmt::new(
        "UPDATE store_mail_policies
         SET stored_msg_count = MAX(0, stored_msg_count - ?),
             used_b2_bytes = MAX(0, used_b2_bytes - ? + ?),
             updated_at_ms = ?
         WHERE shop_id = ?",
        vec![
            total_msgs.into(),
            archived_b2_bytes.into(),
            archive_compressed_i64.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
        ],
    ));

    if let Err(err) = commit_with_outbox(
        mail_db,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "mailbox.vault.archived",
            json!({ "archive_id": archive_id.as_str(), "threads": thread_ids.len() }),
        ),
        now_ms,
    )
    .await
    {
        let _ = vault.delete_object(&archive_key).await;
        return Err(err);
    }

    for k in &keys_to_delete {
        let _ = vault.delete_object(k).await;
    }
    Ok(thread_ids.len())
}
