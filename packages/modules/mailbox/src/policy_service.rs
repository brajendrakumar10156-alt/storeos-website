//! Isolated Mail DB policy (`inbox_enabled` default `false` — Platform-Admin-only!),
//! immutable credit ledger, and Day-1 Gmail/Zoho/Outlook email forwarding settings.

use crate::decoders::decode_policy_row;
use crate::inputs::{
    ConfigureForwardingInput, GrantInboxCreditsInput, SetPlatformInboxPolicyInput,
};
use crate::models::StoreMailPolicyDto;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, RequestContext, ShopId, UlidId};
use storeos_mod_common::{
    commit_with_outbox, guard_platform, guard_read, guard_write, validate_email_basic,
    OutboxMutation,
};

pub const DEFAULT_MAIL_POOL_SLOT: &str = "MAIL_POOL_001";
const MIN_STORAGE_QUOTA_BYTES: i64 = 1024 * 1024;
const MIN_MSG_CHARGE_FLOOR: i64 = 512;

pub async fn ensure_mail_policy(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    now_ms: i64,
) -> Result<StoreMailPolicyDto, EngineError> {
    mail_db
        .exec_batch_atomic(vec![SqlStmt::new(
            "INSERT OR IGNORE INTO store_mail_policies (shop_id, updated_at_ms) VALUES (?, ?)",
            vec![shop_id.into(), now_ms.into()],
        )])
        .await?;
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM store_mail_policies WHERE shop_id = ? LIMIT 1",
            vec![shop_id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "store_mail_policy".to_string(),
            id: shop_id.as_str().to_string(),
        })?;
    decode_policy_row(&row)
}

pub async fn get_mail_policy(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<StoreMailPolicyDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mail_domain", "read")?;
    ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await
}

/// ONLY `Actor::PlatformAdmin` can toggle `inbox_enabled = true/false` or change tenant mail pool/quotas.
pub async fn set_platform_inbox_policy(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SetPlatformInboxPolicyInput,
    now_ms: i64,
) -> Result<StoreMailPolicyDto, EngineError> {
    guard_platform(ctx, "mail_policy", "update")?;
    let cur = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;

    let pool_slot = match input.mail_pool_slot {
        Some(raw) => validate_pool_slot(&raw)?,
        None => cur.mail_pool_slot,
    };
    let quota = input.storage_quota_bytes.unwrap_or(cur.storage_quota_bytes);
    let min_floor = input.min_msg_charge_bytes.unwrap_or(cur.min_msg_charge_bytes);
    let max_msgs = input.max_stored_messages.unwrap_or(cur.max_stored_messages);
    let otp_limit = input.otp_daily_limit.unwrap_or(cur.otp_daily_limit);
    if quota < MIN_STORAGE_QUOTA_BYTES
        || min_floor < MIN_MSG_CHARGE_FLOOR
        || max_msgs < 100
        || otp_limit < 10
    {
        return Err(EngineError::Validation {
            code: "INVALID_MAIL_QUOTA",
            message: "Mail policy quotas/limits are below minimum safety floors".to_string(),
        });
    }

    let stmt = SqlStmt::new(
        "UPDATE store_mail_policies
         SET inbox_enabled = ?, mail_pool_slot = ?, storage_quota_bytes = ?,
             min_msg_charge_bytes = ?, max_stored_messages = ?, otp_daily_limit = ?,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND version = ?",
        vec![
            input.inbox_enabled.into(),
            pool_slot.into(),
            quota.into(),
            min_floor.into(),
            max_msgs.into(),
            otp_limit.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            cur.version.into(),
        ],
    );
    let results = commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "mailbox.policy_updated",
            json!({
                "shop_id": ctx.shop_id.as_str(),
                "inbox_enabled": input.inbox_enabled,
            }),
        ),
        now_ms,
    )
    .await?;
    if results.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent update to store mail policy".to_string(),
        });
    }
    ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await
}

/// ONLY `Actor::PlatformAdmin` can grant or adjust Inbox credits; every delta writes `mail_credit_ledger`.
pub async fn grant_inbox_credits(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: GrantInboxCreditsInput,
    now_ms: i64,
) -> Result<StoreMailPolicyDto, EngineError> {
    guard_platform(ctx, "mail_credits", "grant")?;
    if input.credits_delta == 0 {
        return Err(EngineError::Validation {
            code: "ZERO_CREDIT_DELTA",
            message: "Credit adjustment delta cannot be zero".to_string(),
        });
    }
    let clean_reason = input.reason.trim();
    if clean_reason.is_empty() || clean_reason.len() > 120 {
        return Err(EngineError::Validation {
            code: "INVALID_CREDIT_REASON",
            message: "Credit ledger reason must be 1..=120 chars".to_string(),
        });
    }
    let cur = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;
    let next_balance = cur
        .inbox_credits
        .checked_add(input.credits_delta)
        .ok_or(EngineError::MathOverflow)?;
    if next_balance < 0 {
        return Err(EngineError::Validation {
            code: "NEGATIVE_INBOX_CREDITS",
            message: "Inbox credits balance cannot drop below zero".to_string(),
        });
    }

    let ledger_id = UlidId::new();
    let stmts = vec![
        SqlStmt::new(
            "UPDATE store_mail_policies
             SET inbox_credits = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND version = ?",
            vec![
                next_balance.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                cur.version.into(),
            ],
        ),
        SqlStmt::new(
            "INSERT INTO mail_credit_ledger (id, shop_id, delta, balance_after, reason, reference_id, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                ledger_id.into(),
                (&ctx.shop_id).into(),
                input.credits_delta.into(),
                next_balance.into(),
                clean_reason.into(),
                input.reference_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
            ],
        ),
    ];
    let results = commit_with_outbox(
        mail_db,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "mailbox.credits_adjusted",
            json!({
                "shop_id": ctx.shop_id.as_str(),
                "delta": input.credits_delta,
                "balance_after": next_balance,
            }),
        ),
        now_ms,
    )
    .await?;
    if results.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent modification while granting inbox credits".to_string(),
        });
    }
    ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await
}

/// Configures Day-1 Gmail/Zoho/Outlook email forwarding + optional exhausted-credit fallback.
/// Works even while `inbox_enabled == false`!
pub async fn configure_forwarding(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: ConfigureForwardingInput,
    now_ms: i64,
) -> Result<StoreMailPolicyDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "mail_domain", "update")?;
    let cur = ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await?;

    let target_clean = match input.forwarding_target_email {
        Some(ref raw) if !raw.trim().is_empty() => Some(validate_email_basic(raw, "INVALID_EMAIL")?),
        _ => None,
    };
    if input.forwarding_enabled && target_clean.is_none() {
        return Err(EngineError::Validation {
            code: "FORWARD_TARGET_REQUIRED",
            message: "A valid forwarding_target_email is required when enabling forwarding".to_string(),
        });
    }

    let stmt = SqlStmt::new(
        "UPDATE store_mail_policies
         SET forwarding_enabled = ?, forwarding_fallback_on_exhausted = ?,
             forwarding_target_email = ?, forwarding_verified = ?,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND version = ?",
        vec![
            input.forwarding_enabled.into(),
            input.forwarding_fallback_on_exhausted.into(),
            target_clean.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            input.mark_verified.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            cur.version.into(),
        ],
    );
    let results = commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "mailbox.forwarding_configured",
            json!({
                "shop_id": ctx.shop_id.as_str(),
                "forwarding_enabled": input.forwarding_enabled,
            }),
        ),
        now_ms,
    )
    .await?;
    if results.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent update while configuring forwarding".to_string(),
        });
    }
    ensure_mail_policy(mail_db, &ctx.shop_id, now_ms).await
}

fn validate_pool_slot(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_MAIL_POOL_SLOT",
            message: "Invalid mail_pool_slot binding".to_string(),
        });
    }
    Ok(trimmed.to_string())
}
