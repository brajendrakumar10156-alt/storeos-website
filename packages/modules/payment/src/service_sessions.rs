//! Idempotent `PaymentSession` creation and multi-gateway failover routing.

use crate::connectors::{
    resolve_connector_boxed, ConnectorCredentials, GatewayHttpRequest, GatewayPaymentRequest,
};
use crate::integrity::compute_gateway_fee_minor;
use crate::models::{
    CollectionStatus, CreatePaymentSessionInput, GatewayCode, PaymentMethodKind,
    PaymentSessionDto, SessionStatus, DEFAULT_SESSION_TTL_MS, MAX_SESSION_TTL_MS,
};
use crate::repository::PaymentRepository;
use crate::routing::{plan_failover_chain, GatewayRouteCandidate, RoutingAlgorithm};
use crate::service::PaymentModuleService;
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::{IdempotencyOutcome, IdempotencyStore};
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::types::{
    EngineError, LinearizableKey, Paise, PaymentSessionId, RequestContext,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, validate_clean_metadata,
    OutboxMutation,
};

impl PaymentModuleService {
    /// Creates an idempotent `PaymentSession` with gateway fee check, TTL ceiling, and active
    /// session lock (`2x` click returns cached session or `QueueWait`).
    pub async fn create_payment_session(
        store: &dyn SqlStore,
        idem: &dyn IdempotencyStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePaymentSessionInput,
        now_ms: i64,
    ) -> Result<PaymentSessionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "payment_session", "create")?;
        let idem_clean =
            require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "Idempotency key", 64)?;
        let (_, norm_provider) = GatewayCode::parse_id(&input.provider_id)?;
        let _ = validate_clean_metadata(&input.data, "SECRET_IN_SESSION_DATA")?;

        let scoped_idem = LinearizableKey::CheckoutIdem {
            shop_id: ctx.shop_id.clone(),
            key: format!("sess_{idem_clean}"),
        }
        .to_scoped_key()?;
        match idem.begin_idempotent(&scoped_idem, 30).await? {
            IdempotencyOutcome::CachedComplete(val) => {
                let existing: PaymentSessionDto =
                    serde_json::from_value(val).map_err(|e| EngineError::Permanent(e.to_string()))?;
                assert_session_idempotency_matches(&existing, &input, &norm_provider)?;
                return Ok(existing);
            }
            IdempotencyOutcome::InProgress => {
                if let Some(existing) =
                    PaymentRepository::find_session_by_idempotency(store, &ctx.shop_id, &idem_clean)
                        .await?
                {
                    assert_session_idempotency_matches(&existing, &input, &norm_provider)?;
                    return Ok(existing);
                }
                return Err(EngineError::QueueWait {
                    position: 1,
                    retry_after_secs: 2,
                });
            }
            IdempotencyOutcome::FirstRunPending => {}
        }

        let col = PaymentRepository::find_collection_by_id(
            store,
            &ctx.shop_id,
            &input.payment_collection_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "payment_collection".to_string(),
            id: input.payment_collection_id.to_string(),
        })?;
        if col.status == CollectionStatus::Captured
            || col.status == CollectionStatus::Canceled
            || col.authorized_minor >= col.amount_minor
        {
            return Err(EngineError::InvalidStateTransition {
                entity: "payment_collection",
                from: col.status.as_str().to_string(),
                to: "SESSION_OPEN".to_string(),
            });
        }

        let fee = compute_gateway_fee_minor(
            col.amount_minor,
            input.pass_gateway_fee_to_buyer,
            input.gateway_fee_bps,
        )?;
        let total_charge = col.amount_minor.checked_add(fee)?;
        total_charge.validate_d1_safe()?;
        let ttl = input
            .ttl_ms
            .unwrap_or(DEFAULT_SESSION_TTL_MS)
            .clamp(60_000, MAX_SESSION_TTL_MS);
        let expires_at_ms = now_ms.checked_add(ttl).ok_or(EngineError::MathOverflow)?;
        Paise(expires_at_ms).validate_d1_safe()?;

        let sess = PaymentSessionDto {
            id: PaymentSessionId::new(),
            shop_id: ctx.shop_id.clone(),
            payment_collection_id: col.id.clone(),
            provider_id: norm_provider,
            currency_code: col.currency_code,
            amount_minor: total_charge,
            gateway_fee_minor: fee,
            status: SessionStatus::Pending,
            provider_order_id: input.provider_order_id,
            idempotency_key: idem_clean,
            workflow_response_key: input.workflow_response_key,
            data: input.data,
            expires_at_ms,
            version: 1,
            authorized_at_ms: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted_at_ms: None,
        };

        let stmts = vec![
            PaymentRepository::insert_session_stmt(&sess)?,
            SqlStmt::new(
                "UPDATE payment_collections SET status = 'AWAITING', updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND status = 'NOT_PAID'",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&col.id).into()],
            ),
        ];
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "payment_session.created",
                json!({ "shop_id": ctx.shop_id, "session_id": sess.id, "provider": sess.provider_id }),
            ),
            now_ms,
        )
        .await?;

        let serialized =
            serde_json::to_value(&sess).map_err(|e| EngineError::Permanent(e.to_string()))?;
        idem.complete_idempotent(&scoped_idem, serialized, 3_600)
            .await?;
        Ok(sess)
    }

    /// Selects the highest-priority/lowest-fee healthy gateway and builds the exact outbound HTTP
    /// request for Razorpay/PhonePe/Paytm/Cashfree/Easebuzz/bKash/SSLCommerz/Stripe/Adyen/PayPal/COD/Universal.
    #[allow(clippy::too_many_arguments)]
    pub async fn route_and_prepare_gateway_request(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        session_id: &PaymentSessionId,
        algorithm: RoutingAlgorithm,
        breaker: Option<&InMemorySemianBreaker>,
        creds_by_provider: &[(&str, ConnectorCredentials)],
        method_kind: PaymentMethodKind,
        manual_capture: bool,
        redirect_url: Option<&str>,
        callback_url: Option<&str>,
        now_secs: u64,
    ) -> Result<(String, GatewayHttpRequest), EngineError> {
        guard_read(ctx, &ctx.shop_id, "payment_session", "read")?;
        let sess = PaymentRepository::find_session_by_id(store, &ctx.shop_id, session_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment_session".to_string(),
                id: session_id.to_string(),
            })?;

        let configs = PaymentRepository::list_enabled_provider_configs(store, &ctx.shop_id).await?;
        let candidates: Vec<GatewayRouteCandidate> = if configs.is_empty() {
            vec![GatewayRouteCandidate {
                provider_id: sess.provider_id.clone(),
                fee_bps: 200,
                priority_rank: 100,
                volume_weight: 100,
                recent_success_rate_bps: 9_800,
            }]
        } else {
            configs.iter().map(GatewayRouteCandidate::from).collect()
        };

        let ordered = plan_failover_chain(
            &ctx.shop_id,
            sess.currency_code,
            &candidates,
            algorithm,
            breaker,
            u64::try_from(sess.created_at_ms.max(0)).unwrap_or(1),
            now_secs,
        )?;
        let selected = &ordered
            .first()
            .ok_or_else(|| EngineError::Validation {
                code: "NO_HEALTHY_GATEWAY",
                message: "No healthy payment gateway available".to_string(),
            })?
            .provider_id;

        let (_, norm_selected) = GatewayCode::parse_id(selected)?;
        let creds = creds_by_provider
            .iter()
            .find(|(p, _)| GatewayCode::parse_id(p).map(|(_, n)| n == norm_selected).unwrap_or(false))
            .map(|(_, c)| c)
            .ok_or_else(|| EngineError::Validation {
                code: "MISSING_GATEWAY_CREDENTIALS",
                message: format!("Credentials unavailable for routed gateway '{norm_selected}'"),
            })?;

        let blueprint = if norm_selected.starts_with("custom:") || norm_selected == "universal" {
            PaymentRepository::find_universal_blueprint(store, &ctx.shop_id, &norm_selected).await?
        } else {
            None
        };
        let conn = resolve_connector_boxed(&norm_selected, blueprint)?;
        let http_req = conn.prepare_create_payment(
            &GatewayPaymentRequest {
                reference_id: sess.id.to_string(),
                amount_minor: sess.amount_minor,
                currency: sess.currency_code,
                manual_capture,
                method_kind,
                idempotency_key: sess.idempotency_key.clone(),
                customer_email: None,
                customer_phone: None,
                redirect_url: redirect_url.map(str::to_string),
                callback_url: callback_url.map(str::to_string),
                description: Some(format!("StoreOS Order {}", sess.id)),
                metadata: Map::new(),
            },
            creds,
        )?;
        Ok((norm_selected, http_req))
    }

    /// Routes across healthy gateways, persists updated provider & recalculated gateway fee on the
    /// `PaymentSession` with OCC (`WHERE version = ?`), and returns the prepared request.
    #[allow(clippy::too_many_arguments)]
    pub async fn route_and_commit_gateway_session(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        session_id: &PaymentSessionId,
        algorithm: RoutingAlgorithm,
        breaker: Option<&InMemorySemianBreaker>,
        creds_by_provider: &[(&str, ConnectorCredentials)],
        method_kind: PaymentMethodKind,
        manual_capture: bool,
        pass_gateway_fee_to_buyer: bool,
        redirect_url: Option<&str>,
        callback_url: Option<&str>,
        now_secs: u64,
        now_ms: i64,
    ) -> Result<(String, PaymentSessionDto, GatewayHttpRequest), EngineError> {
        guard_write(ctx, &ctx.shop_id, "payment_session", "update")?;
        let mut sess = PaymentRepository::find_session_by_id(store, &ctx.shop_id, session_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment_session".to_string(),
                id: session_id.to_string(),
            })?;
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
        let configs = PaymentRepository::list_enabled_provider_configs(store, &ctx.shop_id).await?;
        let candidates: Vec<GatewayRouteCandidate> = if configs.is_empty() {
            vec![GatewayRouteCandidate {
                provider_id: sess.provider_id.clone(),
                fee_bps: 200,
                priority_rank: 100,
                volume_weight: 100,
                recent_success_rate_bps: 9_800,
            }]
        } else {
            configs.iter().map(GatewayRouteCandidate::from).collect()
        };
        let ordered = plan_failover_chain(
            &ctx.shop_id,
            sess.currency_code,
            &candidates,
            algorithm,
            breaker,
            u64::try_from(sess.created_at_ms.max(0)).unwrap_or(1),
            now_secs,
        )?;
        let selected_cand = ordered.first().ok_or_else(|| EngineError::Validation {
            code: "NO_HEALTHY_GATEWAY",
            message: "No healthy payment gateway available".to_string(),
        })?;
        let (_, norm_selected) = GatewayCode::parse_id(&selected_cand.provider_id)?;
        let next_fee = compute_gateway_fee_minor(
            col.amount_minor,
            pass_gateway_fee_to_buyer,
            selected_cand.fee_bps,
        )?;
        let next_total = col.amount_minor.checked_add(next_fee)?;
        next_total.validate_d1_safe()?;

        let creds = creds_by_provider
            .iter()
            .find(|(p, _)| GatewayCode::parse_id(p).map(|(_, n)| n == norm_selected).unwrap_or(false))
            .map(|(_, c)| c)
            .ok_or_else(|| EngineError::Validation {
                code: "MISSING_GATEWAY_CREDENTIALS",
                message: format!("Credentials unavailable for routed gateway '{norm_selected}'"),
            })?;
        let blueprint = if norm_selected.starts_with("custom:") || norm_selected == "universal" {
            PaymentRepository::find_universal_blueprint(store, &ctx.shop_id, &norm_selected).await?
        } else {
            None
        };
        let conn = resolve_connector_boxed(&norm_selected, blueprint)?;
        let http_req = conn.prepare_create_payment(
            &GatewayPaymentRequest {
                reference_id: sess.id.to_string(),
                amount_minor: next_total,
                currency: sess.currency_code,
                manual_capture,
                method_kind,
                idempotency_key: sess.idempotency_key.clone(),
                customer_email: None,
                customer_phone: None,
                redirect_url: redirect_url.map(str::to_string),
                callback_url: callback_url.map(str::to_string),
                description: Some(format!("StoreOS Order {}", sess.id)),
                metadata: Map::new(),
            },
            creds,
        )?;

        if norm_selected != sess.provider_id
            || next_fee != sess.gateway_fee_minor
            || next_total != sess.amount_minor
        {
            let stmt = SqlStmt::new(
                "UPDATE payment_sessions
                 SET provider_id = ?, gateway_fee_minor = ?, amount_minor = ?, updated_at_ms = ?, version = version + 1
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    norm_selected.clone().into(),
                    next_fee.0.into(),
                    next_total.0.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&sess.id).into(),
                    sess.version.into(),
                ],
            );
            let res = commit_with_outbox(
                store,
                sink,
                ctx,
                vec![stmt],
                OutboxMutation::named(
                    "payment_session.routed",
                    json!({ "shop_id": ctx.shop_id, "session_id": sess.id, "provider": norm_selected }),
                ),
                now_ms,
            )
            .await?;
            if res.first().is_none_or(|r| r.rows_affected == 0) {
                return Err(EngineError::Conflict {
                    message: "Concurrent modification interrupted session gateway routing"
                        .to_string(),
                });
            }
            sess.provider_id = norm_selected.clone();
            sess.gateway_fee_minor = next_fee;
            sess.amount_minor = next_total;
            sess.version += 1;
            sess.updated_at_ms = now_ms;
        }
        Ok((norm_selected, sess, http_req))
    }
}

fn assert_session_idempotency_matches(
    existing: &PaymentSessionDto,
    input: &CreatePaymentSessionInput,
    norm_provider: &str,
) -> Result<(), EngineError> {
    let clean_prov_order = input
        .provider_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if existing.payment_collection_id != input.payment_collection_id
        || existing.provider_id != norm_provider
        || existing.provider_order_id.as_deref() != clean_prov_order
        || existing.data != input.data
    {
        return Err(EngineError::Validation {
            code: "IDEMPOTENCY_PAYLOAD_MISMATCH",
            message: "Idempotency key already bound to a different payment session payload"
                .to_string(),
        });
    }
    Ok(())
}
