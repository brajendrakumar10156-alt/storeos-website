//! Signed Gateway Webhook Ingestion (`HMAC` + `300s` Replay Window + Atomic Dedup) (`webhooks.rs`).

use crate::inputs::{RecordRenewalOutcomeInput, SubscriptionWebhookInput};
use crate::models::MandateStatus;
use crate::models_ops::WebhookProcessOutcome;
use crate::repository::SubscriptionRepository;
use crate::repository_cycles::SubscriptionCycleRepository;
use crate::service_billing_outcomes::record_renewal_outcome_unlocked;
use crate::service_mandates::{activate_mandate, revoke_mandate};
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::rbac::enforce_tenant_access;
use storeos_kernel::security::hmac::{
    sha256_hex, verify_stripe_webhook_signature, verify_webhook_with_replay_window,
};
use storeos_kernel::types::{
    Actor, EngineError, LinearizableKey, PaymentId, RequestContext, SubscriptionCycleId,
    SubscriptionId, SubscriptionMandateId, TypedId, UlidId,
};
use storeos_mod_common::{commit_with_outbox, OutboxMutation};

const WEBHOOK_DEDUP_TTL_SECS: u64 = 7 * 24 * 3_600;

fn parse_opt_id<Tag>(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<TypedId<Tag>>, EngineError> {
    match obj.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Ok(Some(TypedId::parse(raw)?)),
        None => Ok(None),
    }
}

pub async fn process_subscription_webhook(
    store: &dyn SqlStore,
    locks: &dyn LinearizableLock,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SubscriptionWebhookInput<'_>,
) -> Result<WebhookProcessOutcome, EngineError> {
    enforce_tenant_access(ctx, &ctx.shop_id)?;
    let Actor::WebhookVerifier { provider: actor_provider, .. } = &ctx.actor else {
        return Err(EngineError::Forbidden {
            resource: "subscription".into(),
            operation: "requires_webhook_verifier_actor".into(),
        });
    };
    let norm_provider = input.provider_id.trim().to_ascii_lowercase();
    if norm_provider.is_empty() || actor_provider.trim().to_ascii_lowercase() != norm_provider {
        return Err(EngineError::Forbidden {
            resource: "subscription".into(),
            operation: "webhook_provider_mismatch".into(),
        });
    }

    let now_secs = input.now_ms / 1_000;
    let secret = input.webhook_secret.expose_secret().as_bytes();
    if norm_provider == "stripe" || input.signature_header.contains("t=") {
        let _ = verify_stripe_webhook_signature(
            secret, input.raw_body, input.signature_header, now_secs, input.max_skew_secs,
        )?;
    } else {
        let ts_secs = input.timestamp_secs.ok_or_else(|| {
            EngineError::Unauthorized("Missing timestamp_secs for webhook replay protection".into())
        })?;
        verify_webhook_with_replay_window(
            secret, input.raw_body, input.signature_header, ts_secs, now_secs, input.max_skew_secs,
        )?;
    }

    let parsed: Value = serde_json::from_slice(input.raw_body).map_err(|e| EngineError::Validation {
        code: "INVALID_WEBHOOK_JSON",
        message: format!("Malformed subscription webhook JSON: {e}"),
    })?;
    let obj = parsed.as_object().ok_or_else(|| EngineError::Validation {
        code: "INVALID_WEBHOOK_JSON",
        message: "Webhook payload must be a JSON object".into(),
    })?;

    let event_id = obj
        .get("event_id")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| EngineError::Validation {
            code: "MISSING_WEBHOOK_EVENT_ID",
            message: "Webhook payload missing event_id".into(),
        })?
        .to_string();
    let event_kind = obj
        .get("event_type")
        .or_else(|| obj.get("event"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| EngineError::Validation {
            code: "MISSING_WEBHOOK_EVENT_TYPE",
            message: "Webhook payload missing event_type".into(),
        })?
        .to_ascii_lowercase();

    let sub_id: Option<SubscriptionId> = parse_opt_id(obj, "subscription_id")?;
    let cycle_id: Option<SubscriptionCycleId> = parse_opt_id(obj, "cycle_id")?;
    let mandate_id: Option<SubscriptionMandateId> = parse_opt_id(obj, "mandate_id")?;

    let dedup_key = LinearizableKey::SubscriptionWebhookDedup {
        shop_id: ctx.shop_id.clone(),
        provider: norm_provider.clone(),
        event_id: event_id.clone(),
    }
    .to_scoped_key()?;
    let claimed = locks.set_nx_once(&dedup_key, WEBHOOK_DEDUP_TTL_SECS).await?;
    let event_hash = sha256_hex(event_id.as_bytes());

    if !claimed
        || store
            .query_one_opt(
                "SELECT id FROM subscription_webhook_events WHERE shop_id = ? AND provider_id = ? AND external_event_id_hash = ? LIMIT 1",
                vec![(&ctx.shop_id).into(), norm_provider.as_str().into(), event_hash.as_str().into()],
            )
            .await?
            .is_some()
    {
        return Ok(WebhookProcessOutcome {
            provider_id: norm_provider,
            external_event_id: event_id,
            event_kind,
            deduplicated_noop: true,
            subscription_id: sub_id,
            cycle_id,
            mandate_id,
        });
    }

    let exec_res = dispatch_webhook_domain_effect(
        store, sink, ctx, obj, &norm_provider, &event_id, &event_hash, &event_kind,
        sub_id.as_ref(), cycle_id.as_ref(), mandate_id.as_ref(), input.now_ms,
    )
    .await;

    if exec_res.is_err() {
        let _ = locks.release_nx_once(&dedup_key).await;
    }
    exec_res?;

    Ok(WebhookProcessOutcome {
        provider_id: norm_provider,
        external_event_id: event_id,
        event_kind,
        deduplicated_noop: false,
        subscription_id: sub_id,
        cycle_id,
        mandate_id,
    })
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_webhook_domain_effect(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    obj: &serde_json::Map<String, Value>,
    provider_id: &str,
    event_id: &str,
    event_hash: &str,
    event_kind: &str,
    sub_id: Option<&SubscriptionId>,
    cycle_id: Option<&SubscriptionCycleId>,
    mandate_id: Option<&SubscriptionMandateId>,
    now_ms: i64,
) -> Result<(), EngineError> {
    match event_kind {
        "subscription.charged" | "invoice.paid" => {
            if let (Some(sid), Some(cid)) = (sub_id, cycle_id)
                && let Some(sub) = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sid).await?
                && let Some(cyc) = SubscriptionCycleRepository::find_cycle_by_id(store, &ctx.shop_id, cid).await?
            {
                let pay_id: Option<PaymentId> = parse_opt_id(obj, "payment_id")?;
                let prov_ref = obj.get("provider_payment_ref").and_then(Value::as_str).map(ToString::to_string);
                let _ = record_renewal_outcome_unlocked(
                    store, sink, ctx, sid,
                    RecordRenewalOutcomeInput {
                        cycle_id: cid.clone(),
                        expected_subscription_version: sub.version,
                        expected_cycle_version: cyc.version,
                        charge_succeeded: true,
                        amount_paid_minor: None,
                        payment_id: pay_id,
                        provider_payment_ref: prov_ref,
                        external_invoice_id: None,
                        order_id: None,
                        gst_invoice_id: None,
                        failure_code: None,
                        failure_reason: None,
                    },
                    now_ms,
                )
                .await?;
            }
        }
        "subscription.charge_failed" | "invoice.payment_failed" => {
            if let (Some(sid), Some(cid)) = (sub_id, cycle_id)
                && let Some(sub) = SubscriptionRepository::find_subscription_by_id(store, &ctx.shop_id, sid).await?
                && let Some(cyc) = SubscriptionCycleRepository::find_cycle_by_id(store, &ctx.shop_id, cid).await?
            {
                let f_code = obj.get("failure_code").and_then(Value::as_str).map(ToString::to_string);
                let f_msg = obj.get("failure_reason").and_then(Value::as_str).map(ToString::to_string);
                let _ = record_renewal_outcome_unlocked(
                    store, sink, ctx, sid,
                    RecordRenewalOutcomeInput {
                        cycle_id: cid.clone(),
                        expected_subscription_version: sub.version,
                        expected_cycle_version: cyc.version,
                        charge_succeeded: false,
                        amount_paid_minor: None,
                        payment_id: None,
                        provider_payment_ref: None,
                        external_invoice_id: None,
                        order_id: None,
                        gst_invoice_id: None,
                        failure_code: f_code,
                        failure_reason: f_msg,
                    },
                    now_ms,
                )
                .await?;
            }
        }
        "mandate.activated" => {
            if let Some(mid) = mandate_id
                && let Some(m) = SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mid).await?
                && m.status == MandateStatus::PendingAuth
            {
                let _ = activate_mandate(store, sink, ctx, mid, m.version, now_ms).await?;
            }
        }
        "mandate.revoked" => {
            if let Some(mid) = mandate_id
                && let Some(m) = SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mid).await?
                && m.status != MandateStatus::Revoked
            {
                let _ = revoke_mandate(store, sink, ctx, mid, m.version, Some("psp_webhook_revoked".into()), now_ms).await?;
            }
        }
        _ => {}
    }

    let wh_row_id = UlidId::new();
    let dedup_stmt = SqlStmt::new(
        "INSERT INTO subscription_webhook_events (id, shop_id, provider_id, external_event_id_hash, event_kind, subscription_id, cycle_id, processed_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            wh_row_id.as_str().into(),
            (&ctx.shop_id).into(),
            provider_id.into(),
            event_hash.into(),
            event_kind.into(),
            sub_id.map(Into::into).unwrap_or(SqlValue::Null),
            cycle_id.map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![dedup_stmt],
        OutboxMutation::named(
            "subscription_webhook.received",
            json!({ "shop_id": ctx.shop_id, "provider_id": provider_id, "event_id": event_id, "event_kind": event_kind }),
        ),
        now_ms,
    )
    .await?;
    Ok(())
}
