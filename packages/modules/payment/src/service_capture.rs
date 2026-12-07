//! Payment authorization (integrity + UTR lock) and OCC serialized capture.

use crate::integrity::{verify_gateway_integrity, AmountMismatchTolerance, GatewayReportedAmounts, IntegritySpec};
use crate::models::{AuthorizeSessionInput, CapturePaymentInput, PaymentRecordDto, SessionStatus};
use crate::repository::{new_capture_dto, PaymentRepository};
use crate::service::{actor_label, PaymentModuleService};
use crate::state_machine::{
    derive_collection_status, ensure_capture_within_authorized, validate_session_transition,
};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::security::sanitize::validate_utr_12_digits;
use storeos_kernel::types::{EngineError, LinearizableKey, Paise, PaymentId, RequestContext};
use storeos_mod_common::{commit_with_outbox, guard_write, require_non_empty, OutboxMutation};

impl PaymentModuleService {
    /// Authorizes a `PaymentSession` after verifying gateway integrity (amount, currency, optional
    /// 12-digit single-use UTR lock) and creates the immutable `PaymentRecord`.
    pub async fn authorize_payment_session(
        store: &dyn SqlStore,
        locks: &dyn LinearizableLock,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AuthorizeSessionInput,
        now_ms: i64,
    ) -> Result<PaymentRecordDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "payment", "create")?;
        let sess = PaymentRepository::find_session_by_id(store, &ctx.shop_id, &input.session_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment_session".to_string(),
                id: input.session_id.to_string(),
            })?;
        if now_ms > sess.expires_at_ms {
            return Err(EngineError::Validation {
                code: "PAYMENT_SESSION_EXPIRED",
                message: "Cannot authorize an expired payment session".to_string(),
            });
        }
        if !matches!(sess.status, SessionStatus::Pending | SessionStatus::RequiresMore) {
            return Err(EngineError::InvalidStateTransition {
                entity: "payment_session",
                from: sess.status.as_str().to_string(),
                to: SessionStatus::Authorized.as_str().to_string(),
            });
        }
        validate_session_transition(sess.status, SessionStatus::Authorized)?;
        verify_gateway_integrity(
            &IntegritySpec {
                expected_amount_minor: sess.amount_minor.0,
                expected_currency: sess.currency_code,
                expected_connector_tx_id: None,
            },
            &GatewayReportedAmounts {
                actual_amount_minor: input.verified_amount_minor.0,
                actual_currency: input.verified_currency,
                connector_tx_id: None,
            },
            AmountMismatchTolerance::strict(),
        )?;

        let clean_utr = if let Some(raw_utr) = input.utr_12digit.as_deref() {
            validate_utr_12_digits(raw_utr)?;
            let trimmed = raw_utr.trim().to_string();
            let key = LinearizableKey::RateLimit {
                shop_id: ctx.shop_id.clone(),
                scope: "utr".to_string(),
                subject: trimmed.clone(),
            }
            .to_scoped_key()?;
            if !locks.set_nx_once(&key, 365 * 24 * 3_600).await? {
                return Err(EngineError::Conflict {
                    message: format!("UTR '{trimmed}' has already been redeemed for an order"),
                });
            }
            Some(trimmed)
        } else {
            None
        };

        let col = PaymentRepository::find_collection_by_id(
            store,
            &ctx.shop_id,
            &sess.payment_collection_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "payment_collection".to_string(),
            id: sess.payment_collection_id.to_string(),
        })?;
        let pid_ext = require_non_empty(
            &input.provider_payment_id,
            "INVALID_PROVIDER_PID",
            "Provider payment ID",
            128,
        )?;

        let payment = PaymentRecordDto {
            id: PaymentId::new(),
            shop_id: ctx.shop_id.clone(),
            payment_collection_id: col.id.clone(),
            payment_session_id: sess.id.clone(),
            provider_id: sess.provider_id.clone(),
            provider_payment_id: pid_ext,
            utr_12digit: clean_utr,
            currency_code: sess.currency_code,
            amount_minor: sess.amount_minor,
            captured_minor: Paise(0),
            refunded_minor: Paise(0),
            webhook_verified: input.webhook_verified,
            data: input.connector_data,
            metadata: Map::new(),
            version: 1,
            captured_at_ms: None,
            canceled_at_ms: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };

        let next_auth = col.authorized_minor.checked_add(sess.amount_minor)?;
        let next_status =
            derive_collection_status(col.amount_minor, next_auth, col.captured_minor, false);

        let stmts = vec![
            PaymentRepository::insert_payment_stmt(&payment)?,
            SqlStmt::new(
                "UPDATE payment_sessions SET status = 'AUTHORIZED', authorized_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&sess.id).into(),
                    sess.version.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE payment_collections SET authorized_minor = ?, status = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    next_auth.0.into(),
                    next_status.as_str().into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&col.id).into(),
                    col.version.into(),
                ],
            ),
        ];

        let results = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "payment.authorized",
                json!({ "shop_id": ctx.shop_id, "payment_id": payment.id, "amount_minor": payment.amount_minor.0 }),
            ),
            now_ms,
        )
        .await?;
        if results.get(1).is_none_or(|r| r.rows_affected == 0)
            || results.get(2).is_none_or(|r| r.rows_affected == 0)
        {
            return Err(EngineError::Conflict {
                message: "Concurrent payment session/collection update detected during authorize"
                    .to_string(),
            });
        }
        Ok(payment)
    }

    /// Partial or full capture serialized via OCC version locks (prevents D1 double/over-capture).
    pub async fn capture_payment(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CapturePaymentInput,
        now_ms: i64,
    ) -> Result<PaymentRecordDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "payment", "update")?;
        let payment = PaymentRepository::find_payment_by_id(store, &ctx.shop_id, &input.payment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment".to_string(),
                id: input.payment_id.to_string(),
            })?;
        if payment.canceled_at_ms.is_some() {
            return Err(EngineError::InvalidStateTransition {
                entity: "payment",
                from: "CANCELED".to_string(),
                to: "CAPTURED".to_string(),
            });
        }
        let col = PaymentRepository::find_collection_by_id(
            store,
            &ctx.shop_id,
            &payment.payment_collection_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "payment_collection".to_string(),
            id: payment.payment_collection_id.to_string(),
        })?;
        if let Some(exp) = input.expected_collection_version
            && col.version != exp
        {
            return Err(EngineError::Conflict {
                message: format!("Expected collection version {exp}, got {}", col.version),
            });
        }

        let remaining = payment
            .amount_minor
            .0
            .checked_sub(payment.captured_minor.0)
            .ok_or(EngineError::MathOverflow)?;
        let cap_req = input.amount_minor.unwrap_or(Paise(remaining));
        let next_pay_captured = ensure_capture_within_authorized(
            payment.amount_minor,
            payment.captured_minor,
            cap_req,
        )?;
        let next_col_captured = col.captured_minor.checked_add(cap_req)?;
        let next_col_status = derive_collection_status(
            col.amount_minor,
            col.authorized_minor,
            next_col_captured,
            false,
        );

        let cap = new_capture_dto(
            &ctx.shop_id,
            &payment.id,
            cap_req,
            payment.currency_code,
            input.connector_capture_id,
            actor_label(&ctx.actor),
            now_ms,
        );

        let stmts = vec![
            PaymentRepository::insert_capture_stmt(&cap),
            SqlStmt::new(
                "UPDATE payments SET captured_minor = ?, captured_at_ms = COALESCE(captured_at_ms, ?), updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    next_pay_captured.0.into(),
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&payment.id).into(),
                    payment.version.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE payment_collections SET captured_minor = ?, status = ?, completed_at_ms = CASE WHEN ? = 'CAPTURED' THEN ? ELSE completed_at_ms END, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    next_col_captured.0.into(),
                    next_col_status.as_str().into(),
                    next_col_status.as_str().into(),
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&col.id).into(),
                    col.version.into(),
                ],
            ),
        ];

        let mutation = if let Some(oid) = &col.order_id {
            OutboxMutation::from_event(DomainEvent::PaymentCaptured {
                shop_id: ctx.shop_id.clone(),
                order_id: oid.clone(),
                payment_id: payment.id.clone(),
                provider: payment.provider_id.clone(),
            })?
        } else {
            OutboxMutation::named(
                "payment.captured",
                json!({ "shop_id": ctx.shop_id, "payment_id": payment.id, "captured_minor": cap_req.0 }),
            )
        };
        let results = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        if results.get(1).is_none_or(|r| r.rows_affected == 0)
            || results.get(2).is_none_or(|r| r.rows_affected == 0)
        {
            return Err(EngineError::Conflict {
                message: "Concurrent payment/collection capture conflict detected".to_string(),
            });
        }

        Ok(PaymentRecordDto {
            captured_minor: next_pay_captured,
            captured_at_ms: payment.captured_at_ms.or(Some(now_ms)),
            version: payment.version + 1,
            updated_at_ms: now_ms,
            ..payment
        })
    }
}
