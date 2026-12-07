//! Unified Webhook Signature Verification, Replay Prevention, Atomic Dedup (`set_nx_once`),
//! Integrity Enforcement, Ghost Payment Recovery, and Async Workflow Resumption.

use crate::connectors::{
    resolve_connector_boxed, ConnectorCredentials, IncomingWebhookInput, VerifiedWebhookEvent,
    WebhookDomainKind,
};
use crate::integrity::{verify_gateway_integrity, AmountMismatchTolerance, GatewayReportedAmounts, IntegritySpec};
use crate::models::{
    CollectionStatus, GatewayCode, PaymentCollectionDto, PaymentRecordDto, PaymentSessionDto,
    RefundStatus, SessionStatus,
};
use crate::repository::{new_capture_dto, PaymentRepository};
use crate::state_machine::{
    derive_collection_status, validate_refund_transition, validate_session_transition,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::rbac::enforce_tenant_access;
use storeos_kernel::types::{
    Actor, CartId, EngineError, LinearizableKey, Paise, PaymentId, RefundId, RequestContext,
    WebhookEventId,
};
use storeos_kernel::workflow::{OrchestratorOutcome, TransactionOrchestrator, TransactionStorage};
use storeos_mod_common::{commit_with_outbox, row_i64, row_typed_id, OutboxMutation};

const WEBHOOK_DEDUP_TTL_SECS: u64 = 7 * 24 * 3_600;

#[derive(Clone, Debug)]
pub struct ReconcileWebhookInput<'a> {
    pub provider_id: &'a str,
    pub session_id: &'a storeos_kernel::types::PaymentSessionId,
    pub headers: &'a [(String, String)],
    pub raw_body: &'a [u8],
    pub now_ms: i64,
    pub max_skew_secs: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebhookReconcileOutcome {
    pub external_event_id: String,
    pub event_kind: WebhookDomainKind,
    pub deduplicated_noop: bool,
    pub payment_id: Option<PaymentId>,
    pub collection_status: CollectionStatus,
    pub resumed_workflow: bool,
}

pub struct WebhookProcessor;

impl WebhookProcessor {
    /// Verifies `Actor::WebhookVerifier`, validates connector signature + replay window, claims
    /// single-use dedup key, checks integrity against `PaymentSession` amount & currency, commits
    /// capture + outbox transactionally, and wakes any waiting Ghost Workflow step.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_incoming_webhook(
        store: &dyn SqlStore,
        locks: &dyn LinearizableLock,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        creds: &ConnectorCredentials,
        input: ReconcileWebhookInput<'_>,
        workflow: Option<(&TransactionOrchestrator, &dyn TransactionStorage)>,
    ) -> Result<WebhookReconcileOutcome, EngineError> {
        enforce_tenant_access(ctx, &ctx.shop_id)?;
        let Actor::WebhookVerifier {
            provider: actor_provider,
            ..
        } = &ctx.actor
        else {
            return Err(EngineError::Forbidden {
                resource: "payment_webhook".to_string(),
                operation: "requires_webhook_verifier_actor".to_string(),
            });
        };

        let (gw_code, norm_provider) = GatewayCode::parse_id(input.provider_id)?;
        let (_, actor_norm) = GatewayCode::parse_id(actor_provider)?;
        if actor_norm != norm_provider {
            return Err(EngineError::Forbidden {
                resource: "payment_webhook".to_string(),
                operation: "webhook_provider_mismatch".to_string(),
            });
        }

        let blueprint = if gw_code == GatewayCode::CustomUniversal {
            PaymentRepository::find_universal_blueprint(store, &ctx.shop_id, &norm_provider).await?
        } else {
            None
        };
        let connector = resolve_connector_boxed(&norm_provider, blueprint)?;

        let parsed: VerifiedWebhookEvent = connector.verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: input.headers,
                raw_body: input.raw_body,
                now_secs: input.now_ms / 1_000,
                max_skew_secs: input.max_skew_secs,
            },
            creds,
        )?;

        let session: PaymentSessionDto =
            PaymentRepository::find_session_by_id(store, &ctx.shop_id, input.session_id)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "payment_session".to_string(),
                    id: input.session_id.to_string(),
                })?;
        let (_, sess_provider) = GatewayCode::parse_id(&session.provider_id)?;
        if sess_provider != norm_provider {
            return Err(EngineError::Forbidden {
                resource: "payment_webhook".to_string(),
                operation: "webhook_session_provider_mismatch".to_string(),
            });
        }

        let collection: PaymentCollectionDto = PaymentRepository::find_collection_by_id(
            store,
            &ctx.shop_id,
            &session.payment_collection_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "payment_collection".to_string(),
            id: session.payment_collection_id.to_string(),
        })?;

        if session.status == SessionStatus::Captured
            && matches!(parsed.event_kind, WebhookDomainKind::PaymentCaptured | WebhookDomainKind::PaymentAuthorized)
        {
            return Ok(WebhookReconcileOutcome {
                external_event_id: parsed.external_event_id,
                event_kind: parsed.event_kind,
                deduplicated_noop: true,
                payment_id: None,
                collection_status: collection.status,
                resumed_workflow: false,
            });
        }

        // Validate state transition & gateway integrity BEFORE claiming the 7-day dedup lock
        // so failed validation never drops subsequent legitimate webhook deliveries.
        if matches!(
            parsed.event_kind,
            WebhookDomainKind::PaymentCaptured | WebhookDomainKind::PaymentAuthorized
        ) {
            let target_sess_status = if parsed.event_kind == WebhookDomainKind::PaymentCaptured {
                SessionStatus::Captured
            } else {
                SessionStatus::Authorized
            };
            validate_session_transition(session.status, target_sess_status)?;

            let actual_amt = parsed.amount_minor.unwrap_or(session.amount_minor.0);
            let actual_curr = parsed.currency.unwrap_or(session.currency_code);
            verify_gateway_integrity(
                &IntegritySpec {
                    expected_amount_minor: session.amount_minor.0,
                    expected_currency: session.currency_code,
                    expected_connector_tx_id: session.provider_order_id.clone(),
                },
                &GatewayReportedAmounts {
                    actual_amount_minor: actual_amt,
                    actual_currency: actual_curr,
                    connector_tx_id: parsed.connector_order_id.clone(),
                },
                AmountMismatchTolerance::strict(),
            )?;

            if session.status != SessionStatus::Authorized {
                let projected_auth = collection.authorized_minor.checked_add(session.amount_minor)?;
                let max_collection_auth =
                    collection.amount_minor.checked_add(session.gateway_fee_minor)?;
                if projected_auth > max_collection_auth {
                    return Err(EngineError::Validation {
                        code: "PAYMENT_EXCEEDS_COLLECTION_AMOUNT",
                        message: format!(
                            "Authorizing {} would push collection total {} above allowed ceiling {}",
                            session.amount_minor.0, projected_auth.0, max_collection_auth.0
                        ),
                    });
                }
            }
        }

        // Claim idempotent webhook delivery via SETNX lock BEFORE DB mutation.
        let dedup_key = LinearizableKey::WebhookDedup {
            shop_id: ctx.shop_id.clone(),
            provider: norm_provider.clone(),
            event_id: sanitize_dedup_key(&parsed.external_event_id),
        }
        .to_scoped_key()?;
        let claimed = locks.set_nx_once(&dedup_key, WEBHOOK_DEDUP_TTL_SECS).await?;
        if !claimed {
            return Ok(WebhookReconcileOutcome {
                external_event_id: parsed.external_event_id,
                event_kind: parsed.event_kind,
                deduplicated_noop: true,
                payment_id: None,
                collection_status: collection.status,
                resumed_workflow: false,
            });
        }

        let wh_dedup_id = WebhookEventId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO webhook_dedup_events (id, shop_id, provider_id, external_event_key, processed_at_ms)
             VALUES (?, ?, ?, ?, ?)",
            vec![
                (&wh_dedup_id).into(),
                (&ctx.shop_id).into(),
                norm_provider.clone().into(),
                parsed.external_event_id.clone().into(),
                input.now_ms.into(),
            ],
        )];

        let mut payment_id_out: Option<PaymentId> = None;
        let mut next_col_status = collection.status;
        let mut domain_event: Option<DomainEvent> = None;
        let mut occ_stmt_indices: Vec<usize> = Vec::with_capacity(4);

        match parsed.event_kind {
            WebhookDomainKind::PaymentCaptured | WebhookDomainKind::PaymentAuthorized => {
                let is_captured = parsed.event_kind == WebhookDomainKind::PaymentCaptured;
                let target_sess_status = if is_captured {
                    SessionStatus::Captured
                } else {
                    SessionStatus::Authorized
                };
                let already_authorized = session.status == SessionStatus::Authorized;
                let existing_pay = if already_authorized && is_captured {
                    PaymentRepository::find_active_payment_by_session(
                        store,
                        &ctx.shop_id,
                        &session.id,
                    )
                    .await?
                } else {
                    None
                };

                let (pay_id, cap_amt) = if let Some(existing) = existing_pay {
                    let rem_cap = session
                        .amount_minor
                        .checked_sub(existing.captured_minor)
                        .unwrap_or(Paise(0));
                    let next_pay_cap = existing.captured_minor.checked_add(rem_cap)?;
                    occ_stmt_indices.push(stmts.len());
                    stmts.push(SqlStmt::new(
                        "UPDATE payments
                         SET captured_minor = ?, webhook_verified = 1,
                             captured_at_ms = COALESCE(captured_at_ms, ?),
                             updated_at_ms = ?, version = version + 1
                         WHERE shop_id = ? AND id = ? AND version = ? AND canceled_at_ms IS NULL",
                        vec![
                            next_pay_cap.0.into(),
                            input.now_ms.into(),
                            input.now_ms.into(),
                            (&ctx.shop_id).into(),
                            (&existing.id).into(),
                            existing.version.into(),
                        ],
                    ));
                    (existing.id, rem_cap)
                } else {
                    let new_pay_id = PaymentId::new();
                    let ext_pid = parsed
                        .connector_payment_id
                        .clone()
                        .or_else(|| parsed.connector_order_id.clone())
                        .unwrap_or_else(|| format!("wh_{}", new_pay_id));
                    let initial_cap = if is_captured {
                        session.amount_minor
                    } else {
                        Paise(0)
                    };
                    let payment = PaymentRecordDto {
                        id: new_pay_id.clone(),
                        shop_id: ctx.shop_id.clone(),
                        payment_collection_id: collection.id.clone(),
                        payment_session_id: session.id.clone(),
                        provider_id: norm_provider.clone(),
                        provider_payment_id: ext_pid,
                        utr_12digit: None,
                        currency_code: session.currency_code,
                        amount_minor: session.amount_minor,
                        captured_minor: initial_cap,
                        refunded_minor: Paise(0),
                        webhook_verified: true,
                        data: Map::new(),
                        metadata: Map::new(),
                        version: 1,
                        captured_at_ms: if is_captured { Some(input.now_ms) } else { None },
                        canceled_at_ms: None,
                        created_at_ms: input.now_ms,
                        updated_at_ms: input.now_ms,
                    };
                    stmts.push(PaymentRepository::insert_payment_stmt(&payment)?);
                    (new_pay_id, initial_cap)
                };

                if is_captured && cap_amt.0 > 0 {
                    let cap = new_capture_dto(
                        &ctx.shop_id,
                        &pay_id,
                        cap_amt,
                        session.currency_code,
                        parsed.connector_payment_id.clone(),
                        Some(format!("webhook:{norm_provider}")),
                        input.now_ms,
                    );
                    stmts.push(PaymentRepository::insert_capture_stmt(&cap));
                }

                let next_auth = if already_authorized {
                    collection.authorized_minor
                } else {
                    collection.authorized_minor.checked_add(session.amount_minor)?
                };
                let next_cap = collection.captured_minor.checked_add(cap_amt)?;
                next_col_status = derive_collection_status(
                    collection.amount_minor,
                    next_auth,
                    next_cap,
                    false,
                );

                occ_stmt_indices.push(stmts.len());
                stmts.push(SqlStmt::new(
                    "UPDATE payment_sessions SET status = ?, authorized_at_ms = COALESCE(authorized_at_ms, ?), updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                    vec![
                        target_sess_status.as_str().into(),
                        input.now_ms.into(),
                        input.now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&session.id).into(),
                        session.version.into(),
                    ],
                ));
                occ_stmt_indices.push(stmts.len());
                stmts.push(SqlStmt::new(
                    "UPDATE payment_collections SET authorized_minor = ?, captured_minor = ?, status = ?, updated_at_ms = ?, completed_at_ms = CASE WHEN ? = 'CAPTURED' THEN ? ELSE completed_at_ms END, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                    vec![
                        next_auth.0.into(),
                        next_cap.0.into(),
                        next_col_status.as_str().into(),
                        input.now_ms.into(),
                        next_col_status.as_str().into(),
                        input.now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&collection.id).into(),
                        collection.version.into(),
                    ],
                ));

                if let Some(oid) = &collection.order_id && is_captured {
                    domain_event = Some(DomainEvent::PaymentCaptured {
                        shop_id: ctx.shop_id.clone(),
                        order_id: oid.clone(),
                        payment_id: pay_id.clone(),
                        provider: norm_provider.clone(),
                    });
                }
                payment_id_out = Some(pay_id);
            }
            WebhookDomainKind::PaymentFailed => {
                if session.status == SessionStatus::Pending || session.status == SessionStatus::RequiresMore {
                    validate_session_transition(session.status, SessionStatus::Error)?;
                    occ_stmt_indices.push(stmts.len());
                    stmts.push(SqlStmt::new(
                        "UPDATE payment_sessions SET status = 'ERROR', updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
                        vec![
                            input.now_ms.into(),
                            (&ctx.shop_id).into(),
                            (&session.id).into(),
                            session.version.into(),
                        ],
                    ));
                    stmts.push(SqlStmt::new(
                        "UPDATE payment_attempts SET status = 'FAILED', error_message = ?, updated_at_ms = ?
                         WHERE shop_id = ? AND payment_session_id = ? AND status IN ('STARTED', 'PENDING', 'REQUIRES_ACTION')",
                        vec![
                            parsed.raw_event_name.clone().into(),
                            input.now_ms.into(),
                            (&ctx.shop_id).into(),
                            (&session.id).into(),
                        ],
                    ));
                    if let Some(cart_str) = collection.metadata.get("cart_id").and_then(|v| v.as_str())
                        && let Ok(cart_id) = CartId::parse(cart_str)
                    {
                        domain_event = Some(DomainEvent::PaymentFailed {
                            shop_id: ctx.shop_id.clone(),
                            cart_id,
                            provider: norm_provider.clone(),
                            reason: parsed.raw_event_name.clone(),
                        });
                    }
                }
            }
            WebhookDomainKind::RefundSucceeded | WebhookDomainKind::RefundFailed => {
                let target_ref_status = if parsed.event_kind == WebhookDomainKind::RefundSucceeded {
                    RefundStatus::Succeeded
                } else {
                    RefundStatus::Failed
                };
                if let Some(ref_row) = find_pending_or_connector_refund(
                    store,
                    &ctx.shop_id,
                    &collection.id,
                    parsed.connector_refund_id.as_deref(),
                )
                .await?
                {
                    let rf_id: RefundId = row_typed_id(&ref_row, "id")?;
                    let rf_pay_id: PaymentId = row_typed_id(&ref_row, "payment_id")?;
                    let rf_ver = row_i64(&ref_row, "version")?;
                    let rf_amt = row_i64(&ref_row, "amount_minor")?;
                    let cur_status = RefundStatus::parse(
                        ref_row.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                    )?;
                    validate_refund_transition(cur_status, target_ref_status)?;

                    occ_stmt_indices.push(stmts.len());
                    stmts.push(SqlStmt::new(
                        "UPDATE refunds SET status = ?, connector_refund_id = COALESCE(?, connector_refund_id), updated_at_ms = ?, version = version + 1
                         WHERE shop_id = ? AND id = ? AND version = ?",
                        vec![
                            target_ref_status.as_str().into(),
                            parsed.connector_refund_id.as_deref().map(Into::into).unwrap_or(storeos_kernel::db::SqlValue::Null),
                            input.now_ms.into(),
                            (&ctx.shop_id).into(),
                            (&rf_id).into(),
                            rf_ver.into(),
                        ],
                    ));
                    if target_ref_status == RefundStatus::Succeeded {
                        let apply_amt = parsed.amount_minor.unwrap_or(rf_amt).min(rf_amt);
                        occ_stmt_indices.push(stmts.len());
                        stmts.push(SqlStmt::new(
                            "UPDATE payments SET refunded_minor = refunded_minor + ?, updated_at_ms = ?, version = version + 1
                             WHERE shop_id = ? AND id = ? AND (captured_minor - refunded_minor) >= ?",
                            vec![
                                apply_amt.into(),
                                input.now_ms.into(),
                                (&ctx.shop_id).into(),
                                (&rf_pay_id).into(),
                                apply_amt.into(),
                            ],
                        ));
                        occ_stmt_indices.push(stmts.len());
                        stmts.push(SqlStmt::new(
                            "UPDATE payment_collections SET refunded_minor = refunded_minor + ?, updated_at_ms = ?, version = version + 1
                             WHERE shop_id = ? AND id = ? AND version = ? AND (captured_minor - refunded_minor) >= ?",
                            vec![
                                apply_amt.into(),
                                input.now_ms.into(),
                                (&ctx.shop_id).into(),
                                (&collection.id).into(),
                                collection.version.into(),
                                apply_amt.into(),
                            ],
                        ));
                        domain_event = Some(DomainEvent::RefundApproved {
                            shop_id: ctx.shop_id.clone(),
                            refund_id: rf_id,
                            amount_minor: Paise(apply_amt),
                        });
                    }
                    payment_id_out = Some(rf_pay_id);
                }
            }
            WebhookDomainKind::DisputeOpened => {
                let mut next_meta = collection.metadata.clone();
                next_meta.insert("dispute_opened".to_string(), serde_json::Value::Bool(true));
                next_meta.insert(
                    "dispute_event_id".to_string(),
                    serde_json::Value::String(parsed.external_event_id.clone()),
                );
                let meta_json = serde_json::to_string(&next_meta)
                    .map_err(|e| EngineError::Permanent(e.to_string()))?;
                occ_stmt_indices.push(stmts.len());
                stmts.push(SqlStmt::new(
                    "UPDATE payment_collections SET metadata_json = ?, updated_at_ms = ?, version = version + 1
                     WHERE shop_id = ? AND id = ? AND version = ?",
                    vec![
                        meta_json.into(),
                        input.now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&collection.id).into(),
                        collection.version.into(),
                    ],
                ));
                domain_event = Some(DomainEvent::SecurityAlert {
                    shop_id: ctx.shop_id.clone(),
                    summary: format!(
                        "Chargeback/dispute opened via {norm_provider} on session {} (event {})",
                        session.id, parsed.external_event_id
                    ),
                });
            }
            WebhookDomainKind::IgnoredInfoEvent => {}
        }

        let mutation = match domain_event {
            Some(ev) => OutboxMutation::from_event(ev)?,
            None => OutboxMutation::named(
                "payment.webhook_reconciled",
                json!({
                    "shop_id": ctx.shop_id,
                    "provider": norm_provider,
                    "external_event_id": parsed.external_event_id,
                    "session_id": session.id,
                }),
            ),
        };

        let results = match commit_with_outbox(store, sink, ctx, stmts, mutation, input.now_ms).await {
            Ok(res) => res,
            Err(err) => {
                let _ = locks.release_nx_once(&dedup_key).await;
                return Err(err);
            }
        };
        for idx in occ_stmt_indices {
            if results.get(idx).is_none_or(|r| r.rows_affected == 0) {
                let _ = locks.release_nx_once(&dedup_key).await;
                return Err(EngineError::Conflict {
                    message: "Concurrent webhook reconciliation OCC conflict detected".to_string(),
                });
            }
        }

        let mut resumed_workflow = false;
        if matches!(parsed.event_kind, WebhookDomainKind::PaymentCaptured)
            && let (Some((orchestrator, storage)), Some(resp_key)) =
                (workflow, session.workflow_response_key.as_deref())
        {
            let outcome = orchestrator
                .register_step_success_at(
                    storage,
                    &ctx.shop_id,
                    resp_key,
                    json!({
                        "provider": norm_provider,
                        "payment_id": payment_id_out,
                        "amount_minor": session.amount_minor.0,
                    }),
                    input.now_ms,
                )
                .await?;
            resumed_workflow = !matches!(outcome, OrchestratorOutcome::Reverted { .. });
        }

        Ok(WebhookReconcileOutcome {
            external_event_id: parsed.external_event_id,
            event_kind: parsed.event_kind,
            deduplicated_noop: false,
            payment_id: payment_id_out,
            collection_status: next_col_status,
            resumed_workflow,
        })
    }
}

fn sanitize_dedup_key(raw_evt_id: &str) -> String {
    let mut out = String::with_capacity(raw_evt_id.len().min(64));
    for ch in raw_evt_id.chars().take(64) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "evt".to_string()
    } else {
        out
    }
}

async fn find_pending_or_connector_refund(
    store: &dyn SqlStore,
    shop_id: &storeos_kernel::types::ShopId,
    collection_id: &storeos_kernel::types::PaymentCollectionId,
    connector_refund_id: Option<&str>,
) -> Result<Option<Map<String, serde_json::Value>>, EngineError> {
    if let Some(ext_rid) = connector_refund_id.map(str::trim).filter(|s| !s.is_empty())
        && let Some(row) = store
            .query_one_opt(
                "SELECT id, payment_id, status, amount_minor, version FROM refunds
                 WHERE shop_id = ? AND payment_collection_id = ? AND connector_refund_id = ? LIMIT 1",
                vec![shop_id.into(), collection_id.into(), ext_rid.into()],
            )
            .await?
    {
        return Ok(Some(row));
    }
    store
        .query_one_opt(
            "SELECT id, payment_id, status, amount_minor, version FROM refunds
             WHERE shop_id = ? AND payment_collection_id = ? AND status IN ('PENDING_APPROVAL', 'PENDING_GATEWAY')
             ORDER BY created_at_ms DESC LIMIT 1",
            vec![shop_id.into(), collection_id.into()],
        )
        .await
}
