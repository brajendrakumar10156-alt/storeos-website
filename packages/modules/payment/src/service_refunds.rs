//! Refund initiation, maker-checker owner approval, and refund reason catalog.

use crate::models::{
    RefundDto, RefundReasonDto, RefundStatus, RequestRefundInput, PENDING_REFUND_RECOVERY_MS,
};
use crate::repository::{opt_text_sql, PaymentRepository};
use crate::service::PaymentModuleService;
use crate::state_machine::{ensure_refund_within_captured, validate_refund_transition};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, RefundId, RefundReasonId, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_write, require_non_empty, sanitize_slug,
    OutboxMutation,
};

impl PaymentModuleService {
    /// Initiates a partial or full refund bounded by `captured - refunded`, supporting idempotent
    /// stale-pending recovery (`> 15 min`) and optional maker-checker owner approval.
    pub async fn request_refund(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RequestRefundInput,
        now_ms: i64,
    ) -> Result<RefundDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "refund", "create")?;
        if let Some(ref idem) = input.idempotency_key
            && !idem.trim().is_empty()
            && let Some(existing) =
                PaymentRepository::find_refund_by_idempotency(store, &ctx.shop_id, idem.trim())
                    .await?
        {
            if existing.status == RefundStatus::PendingGateway
                && now_ms.saturating_sub(existing.updated_at_ms) < PENDING_REFUND_RECOVERY_MS
            {
                return Err(EngineError::Conflict {
                    message: "Refund with this idempotency key is still in flight".to_string(),
                });
            }
            return Ok(existing);
        }

        let payment = PaymentRepository::find_payment_by_id(store, &ctx.shop_id, &input.payment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment".to_string(),
                id: input.payment_id.to_string(),
            })?;
        let next_refunded = ensure_refund_within_captured(
            payment.captured_minor,
            payment.refunded_minor,
            input.amount_minor,
        )?;
        input.amount_minor.validate_d1_safe()?;

        let status = if input.require_owner_approval {
            RefundStatus::PendingApproval
        } else {
            RefundStatus::Succeeded
        };
        let clean_idem = input
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let refund = RefundDto {
            id: RefundId::new(),
            shop_id: ctx.shop_id.clone(),
            payment_id: payment.id.clone(),
            payment_collection_id: payment.payment_collection_id.clone(),
            refund_reason_id: input.refund_reason_id,
            amount_minor: input.amount_minor,
            currency_code: payment.currency_code,
            method: input.method,
            status,
            idempotency_key: clean_idem,
            connector_refund_id: None,
            note: input.note,
            requires_owner_approval: input.require_owner_approval,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };

        let mut stmts = Vec::with_capacity(3);
        let mut pay_stmt_idx: Option<usize> = None;
        let mut col_stmt_idx: Option<usize> = None;
        if status == RefundStatus::Succeeded {
            pay_stmt_idx = Some(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE payments SET refunded_minor = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ? AND (captured_minor - refunded_minor) >= ?",
                vec![
                    next_refunded.0.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&payment.id).into(),
                    payment.version.into(),
                    input.amount_minor.0.into(),
                ],
            ));
            col_stmt_idx = Some(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE payment_collections SET refunded_minor = refunded_minor + ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND (captured_minor - refunded_minor) >= ?",
                vec![
                    input.amount_minor.0.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&payment.payment_collection_id).into(),
                    input.amount_minor.0.into(),
                ],
            ));
        }
        let refund_stmt_idx = stmts.len();
        let required_remaining_minor = if status == RefundStatus::Succeeded {
            0
        } else {
            refund.amount_minor.0
        };
        stmts.push(SqlStmt::new(
            "INSERT INTO refunds (
                id, shop_id, payment_id, payment_collection_id, refund_reason_id, amount_minor,
                currency_code, method, status, idempotency_key, connector_refund_id, note,
                requires_owner_approval, version, created_at_ms, updated_at_ms
             )
             SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
             WHERE COALESCE((SELECT captured_minor - refunded_minor FROM payments WHERE shop_id = ? AND id = ?), 0)
                 - COALESCE((SELECT SUM(amount_minor) FROM refunds WHERE shop_id = ? AND payment_id = ? AND status IN ('PENDING_APPROVAL', 'PENDING_GATEWAY')), 0) >= ?",
            vec![
                (&refund.id).into(),
                (&refund.shop_id).into(),
                (&refund.payment_id).into(),
                (&refund.payment_collection_id).into(),
                refund
                    .refund_reason_id
                    .as_ref()
                    .map(Into::into)
                    .unwrap_or(storeos_kernel::db::SqlValue::Null),
                refund.amount_minor.0.into(),
                refund.currency_code.as_str().into(),
                refund.method.as_str().into(),
                refund.status.as_str().into(),
                opt_text_sql(refund.idempotency_key.as_deref()),
                opt_text_sql(refund.connector_refund_id.as_deref()),
                opt_text_sql(refund.note.as_deref()),
                refund.requires_owner_approval.into(),
                refund.version.into(),
                refund.created_at_ms.into(),
                refund.updated_at_ms.into(),
                (&ctx.shop_id).into(),
                (&payment.id).into(),
                (&ctx.shop_id).into(),
                (&payment.id).into(),
                required_remaining_minor.into(),
            ],
        ));

        let mutation = if status == RefundStatus::Succeeded {
            OutboxMutation::from_event(DomainEvent::RefundApproved {
                shop_id: ctx.shop_id.clone(),
                refund_id: refund.id.clone(),
                amount_minor: refund.amount_minor,
            })?
        } else {
            OutboxMutation::named(
                "refund.pending_approval",
                json!({ "shop_id": ctx.shop_id, "refund_id": refund.id, "amount_minor": refund.amount_minor.0 }),
            )
        };
        let results = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        if let Some(p_idx) = pay_stmt_idx
            && results.get(p_idx).is_none_or(|r| r.rows_affected == 0)
        {
            return Err(EngineError::Conflict {
                message: "Concurrent refund modification or insufficient captured balance"
                    .to_string(),
            });
        }
        if let Some(c_idx) = col_stmt_idx
            && results.get(c_idx).is_none_or(|r| r.rows_affected == 0)
        {
            return Err(EngineError::Conflict {
                message: "Concurrent payment collection refund conflict".to_string(),
            });
        }
        if results
            .get(refund_stmt_idx)
            .is_none_or(|r| r.rows_affected == 0)
        {
            return Err(EngineError::Validation {
                code: "REFUND_EXCEEDS_CAPTURABLE",
                message: "Cumulative approved and pending refunds exceed captured payment balance"
                    .to_string(),
            });
        }
        Ok(refund)
    }

    /// Maker-checker Owner-only approval for high-risk refunds held in `PENDING_APPROVAL`.
    pub async fn approve_refund(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        refund_id: &RefundId,
        connector_refund_id: Option<String>,
        now_ms: i64,
    ) -> Result<RefundDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "refund", "approve")?;
        let refund = PaymentRepository::find_refund_by_id(store, &ctx.shop_id, refund_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "refund".to_string(),
                id: refund_id.to_string(),
            })?;
        validate_refund_transition(refund.status, RefundStatus::Succeeded)?;

        let payment = PaymentRepository::find_payment_by_id(store, &ctx.shop_id, &refund.payment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment".to_string(),
                id: refund.payment_id.to_string(),
            })?;
        let next_refunded = ensure_refund_within_captured(
            payment.captured_minor,
            payment.refunded_minor,
            refund.amount_minor,
        )?;

        let stmts = vec![
            SqlStmt::new(
                "UPDATE refunds SET status = 'SUCCEEDED', connector_refund_id = COALESCE(?, connector_refund_id), updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    opt_text_sql(connector_refund_id.as_deref()),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&refund.id).into(),
                    refund.version.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE payments SET refunded_minor = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ? AND (captured_minor - refunded_minor) >= ?",
                vec![
                    next_refunded.0.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&payment.id).into(),
                    payment.version.into(),
                    refund.amount_minor.0.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE payment_collections SET refunded_minor = refunded_minor + ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND (captured_minor - refunded_minor) >= ?",
                vec![
                    refund.amount_minor.0.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&refund.payment_collection_id).into(),
                    refund.amount_minor.0.into(),
                ],
            ),
        ];

        let results = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::from_event(DomainEvent::RefundApproved {
                shop_id: ctx.shop_id.clone(),
                refund_id: refund.id.clone(),
                amount_minor: refund.amount_minor,
            })?,
            now_ms,
        )
        .await?;
        if results.first().is_none_or(|r| r.rows_affected == 0)
            || results.get(1).is_none_or(|r| r.rows_affected == 0)
            || results.get(2).is_none_or(|r| r.rows_affected == 0)
        {
            return Err(EngineError::Conflict {
                message: "Concurrent refund approval or stale version detected".to_string(),
            });
        }

        Ok(RefundDto {
            status: RefundStatus::Succeeded,
            connector_refund_id: connector_refund_id.or(refund.connector_refund_id),
            version: refund.version + 1,
            updated_at_ms: now_ms,
            ..refund
        })
    }

    pub async fn create_refund_reason(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        label: &str,
        raw_code: &str,
        description: Option<String>,
        now_ms: i64,
    ) -> Result<RefundReasonDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "refund", "create")?;
        let clean_label = require_non_empty(label, "INVALID_REFUND_REASON", "Label", 80)?;
        let clean_code = sanitize_slug(raw_code, "INVALID_REFUND_REASON_CODE", 40)?;
        let dto = RefundReasonDto {
            id: RefundReasonId::new(),
            shop_id: ctx.shop_id.clone(),
            label: clean_label,
            code: clean_code,
            description,
            created_at_ms: now_ms,
        };
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![PaymentRepository::insert_refund_reason_stmt(&dto)],
            OutboxMutation::named(
                "refund_reason.created",
                json!({ "shop_id": ctx.shop_id, "code": dto.code }),
            ),
            now_ms,
        )
        .await?;
        Ok(dto)
    }
}
