//! Signed Platform Billing Webhooks (`+/-300s` replay window, multi-secret rotation & dedup).

use crate::inputs::RecordRenewalOutcomeInput;
use crate::models::{PlatformMandateStatus, PlatformPayoutStatus};
use crate::models_ops::PlatformWebhookOutcome;
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_events::PlatformEventRepository;
use crate::repository_mandates::PlatformMandateRepository;
use crate::repository_payouts::PlatformPayoutRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::commit_pb_named_mutation;
use crate::service_mandates::{activate_mandate, revoke_mandate};
use crate::service_outcomes::record_renewal_outcome_unlocked;
use serde_json::{json, Value};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::rbac::enforce_tenant_access;
use storeos_kernel::rbac_platform::is_webhook_platform_billing_allowed;
use storeos_kernel::security::hmac::{
    sha256_hex, verify_hmac_sha256_hex, verify_stripe_webhook_signature,
    verify_webhook_with_replay_window,
};
use storeos_kernel::types::{
    Actor, EngineError, LinearizableKey, Paise, PlatformCycleId, PlatformMandateId,
    PlatformPayoutBatchId, PlatformSubscriptionId, RequestContext, SecretString, TypedId,
};

const WEBHOOK_DEDUP_TTL_SECS: u64 = 7 * 24 * 3_600;
const MAX_WEBHOOK_SKEW_SECS: i64 = 300;

fn parse_opt_id<Tag>(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<TypedId<Tag>>, EngineError> {
    match obj.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Ok(Some(TypedId::parse(raw)?)),
        None => Ok(None),
    }
}

fn verify_any_rotated_secret(
    provider_id: &str,
    raw_body: &[u8],
    sig_header: &str,
    timestamp_secs: Option<i64>,
    secrets: &[SecretString],
    now_ms: i64,
) -> Result<(), EngineError> {
    if secrets.is_empty() {
        return Err(EngineError::Unauthorized("No webhook secrets configured".into()));
    }
    let now_secs = now_ms / 1_000;
    let mut last_err = None;
    for sec in secrets {
        let bytes = sec.expose_secret().as_bytes();
        let attempt = if provider_id == "stripe" || sig_header.contains("t=") {
            verify_stripe_webhook_signature(
                bytes,
                raw_body,
                sig_header,
                now_secs,
                MAX_WEBHOOK_SKEW_SECS,
            )
            .map(|_| ())
        } else {
            let Some(ts_secs) = timestamp_secs else {
                return Err(EngineError::Unauthorized(
                    "Missing webhook timestamp_secs for replay protection".into(),
                ));
            };
            let skew = now_secs.abs_diff(ts_secs);
            if skew > MAX_WEBHOOK_SKEW_SECS as u64 {
                Err(EngineError::Unauthorized(format!(
                    "Webhook timestamp outside replay window ({skew}s > {MAX_WEBHOOK_SKEW_SECS}s)"
                )))
            } else {
                let ts_bound = [format!("{ts_secs}.").as_bytes(), raw_body].concat();
                if verify_hmac_sha256_hex(bytes, &ts_bound, sig_header).is_ok() {
                    Ok(())
                } else {
                    verify_webhook_with_replay_window(
                        bytes,
                        raw_body,
                        sig_header,
                        ts_secs,
                        now_secs,
                        MAX_WEBHOOK_SKEW_SECS,
                    )
                }
            }
        };
        if attempt.is_ok() {
            return Ok(());
        }
        last_err = attempt.err();
    }
    Err(last_err.unwrap_or_else(|| EngineError::Unauthorized("Webhook HMAC mismatch".into())))
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_webhook(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    locks: Option<&dyn LinearizableLock>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    provider_id: &str,
    raw_body: &[u8],
    signature_header: &str,
    timestamp_secs: Option<i64>,
    webhook_secrets: &[SecretString],
    now_ms: i64,
) -> Result<PlatformWebhookOutcome, EngineError> {
    enforce_tenant_access(ctx, &ctx.shop_id)?;
    let Actor::WebhookVerifier { provider, .. } = &ctx.actor else {
        return Err(EngineError::Forbidden {
            resource: "platform_subscription".into(),
            operation: "requires_webhook_verifier".into(),
        });
    };
    let norm_provider = provider_id.trim().to_ascii_lowercase();
    if norm_provider.is_empty() || provider.trim().to_ascii_lowercase() != norm_provider {
        return Err(EngineError::Forbidden {
            resource: "platform_subscription".into(),
            operation: "webhook_provider_mismatch".into(),
        });
    }
    if !is_webhook_platform_billing_allowed("platform_subscription", "update") {
        return Err(EngineError::Forbidden {
            resource: "platform_subscription".into(),
            operation: "webhook_denied".into(),
        });
    }

    verify_any_rotated_secret(
        &norm_provider,
        raw_body,
        signature_header,
        timestamp_secs,
        webhook_secrets,
        now_ms,
    )?;

    let parsed: Value = serde_json::from_slice(raw_body).map_err(|e| EngineError::Validation {
        code: "INVALID_WEBHOOK_JSON",
        message: format!("Invalid JSON webhook body: {e}"),
    })?;
    let obj = parsed.as_object().ok_or_else(|| EngineError::Validation {
        code: "INVALID_WEBHOOK_JSON",
        message: "Webhook body must be a JSON object".into(),
    })?;
    let event_id = obj
        .get("event_id")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| EngineError::Validation {
            code: "MISSING_WEBHOOK_EVENT_ID",
            message: "Webhook missing event_id".into(),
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
            message: "Webhook missing event_type".into(),
        })?
        .to_ascii_lowercase();

    let sub_id: Option<PlatformSubscriptionId> = parse_opt_id(obj, "subscription_id")?;
    let cycle_id: Option<PlatformCycleId> = parse_opt_id(obj, "cycle_id")?;
    let mandate_id: Option<PlatformMandateId> = parse_opt_id(obj, "mandate_id")?;

    let dedup_key = LinearizableKey::PlatformWebhookDedup {
        provider: norm_provider.clone(),
        event_id: event_id.clone(),
    }
    .to_scoped_key()?;
    if let Some(lock_store) = locks {
        let claimed = lock_store.set_nx_once(&dedup_key, WEBHOOK_DEDUP_TTL_SECS).await?;
        if !claimed {
            return Ok(PlatformWebhookOutcome {
                provider_id: norm_provider,
                external_event_id: event_id,
                event_kind,
                deduplicated_noop: true,
                subscription_id: sub_id,
                cycle_id,
                mandate_id,
            });
        }
    }

    let event_hash = sha256_hex(event_id.as_bytes());
    if PlatformEventRepository::has_webhook_event(store, &norm_provider, &event_hash).await? {
        return Ok(PlatformWebhookOutcome {
            provider_id: norm_provider,
            external_event_id: event_id,
            event_kind,
            deduplicated_noop: true,
            subscription_id: sub_id,
            cycle_id,
            mandate_id,
        });
    }

    match event_kind.as_str() {
        "cycle.paid" | "payment.captured" | "subscription.charged" => {
            if let Some(ref cid) = cycle_id
                && let Some(sub) = PlatformSubscriptionRepository::find_subscription_by_shop(store, &ctx.shop_id).await?
                && let Some(cyc) = PlatformCycleRepository::find_cycle_by_id(store, &ctx.shop_id, cid).await?
            {
                let pref = obj.get("provider_payment_ref").and_then(Value::as_str).map(ToString::to_string);
                let _ = record_renewal_outcome_unlocked(
                    store,
                    store_db,
                    sink,
                    ctx,
                    &ctx.shop_id,
                    RecordRenewalOutcomeInput {
                        cycle_id: cid.clone(),
                        expected_subscription_version: sub.version,
                        expected_cycle_version: cyc.version,
                        charge_succeeded: true,
                        amount_paid_minor: obj.get("amount_paid_minor").and_then(Value::as_i64).map(Paise),
                        provider_payment_ref: pref,
                        failure_code: None,
                    },
                    now_ms,
                )
                .await?;
            }
        }
        "cycle.failed" | "payment.failed" | "subscription.charge_failed" => {
            if let Some(ref cid) = cycle_id
                && let Some(sub) = PlatformSubscriptionRepository::find_subscription_by_shop(store, &ctx.shop_id).await?
                && let Some(cyc) = PlatformCycleRepository::find_cycle_by_id(store, &ctx.shop_id, cid).await?
            {
                let fcode = obj.get("failure_code").and_then(Value::as_str).map(ToString::to_string);
                let _ = record_renewal_outcome_unlocked(
                    store,
                    store_db,
                    sink,
                    ctx,
                    &ctx.shop_id,
                    RecordRenewalOutcomeInput {
                        cycle_id: cid.clone(),
                        expected_subscription_version: sub.version,
                        expected_cycle_version: cyc.version,
                        charge_succeeded: false,
                        amount_paid_minor: None,
                        provider_payment_ref: None,
                        failure_code: fcode,
                    },
                    now_ms,
                )
                .await?;
            }
        }
        "mandate.activated" => {
            if let Some(ref mid) = mandate_id
                && let Some(m) = PlatformMandateRepository::find_mandate_by_id(store, &ctx.shop_id, mid).await?
                && m.status == PlatformMandateStatus::PendingAuth
            {
                let admin_ctx = RequestContext::try_new(
                    ctx.shop_id.clone(),
                    Actor::PlatformAdmin {
                        user_id: storeos_kernel::types::UserId::new(),
                    },
                    ctx.default_currency,
                    ctx.subscription,
                )?;
                let _ = activate_mandate(store, sink, &admin_ctx, &ctx.shop_id, mid, m.version, now_ms).await?;
            }
        }
        "mandate.revoked" => {
            if let Some(ref mid) = mandate_id
                && let Some(m) = PlatformMandateRepository::find_mandate_by_id(store, &ctx.shop_id, mid).await?
                && m.status != PlatformMandateStatus::Revoked
            {
                let admin_ctx = RequestContext::try_new(
                    ctx.shop_id.clone(),
                    Actor::PlatformAdmin {
                        user_id: storeos_kernel::types::UserId::new(),
                    },
                    ctx.default_currency,
                    ctx.subscription,
                )?;
                let _ = revoke_mandate(store, sink, &admin_ctx, mid, m.version, Some("psp_webhook_revoked".into()), now_ms).await?;
            }
        }
        "payout.settled" => {
            if let Some(bid) = parse_opt_id::<storeos_kernel::types::ids_platform_billing::PlatformPayoutBatchTag>(obj, "batch_id")?
                && let Some(mut b) = PlatformPayoutRepository::find_payout_batch_by_id(store, &bid).await?
                && matches!(b.status, PlatformPayoutStatus::Processing | PlatformPayoutStatus::Unresolved)
            {
                let bv = b.version;
                b.status = PlatformPayoutStatus::Paid;
                b.utr_reference = obj.get("utr_reference").and_then(Value::as_str).map(ToString::to_string);
                b.settled_at_ms = Some(now_ms);
                let stmt = PlatformPayoutRepository::update_payout_batch_outcome_stmt(&b, bv);
                commit_pb_named_mutation(
                    store, sink, ctx, vec![stmt], None,
                    ("platform_billing.payout_webhook_settled", json!({ "batch_id": bid })),
                    now_ms,
                )
                .await?;
            }
        }
        _ => {}
    }

    let _unused: Option<PlatformPayoutBatchId> = None;
    let dedup_stmt = PlatformEventRepository::insert_webhook_dedup_stmt(
        &norm_provider,
        &event_hash,
        &event_kind,
        Some(&ctx.shop_id),
        cycle_id.as_ref(),
        now_ms,
    );
    match commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![dedup_stmt],
        None,
        (
            "platform_billing.webhook_processed",
            json!({ "provider": norm_provider, "event_id": event_id, "event_kind": event_kind }),
        ),
        now_ms,
    )
    .await
    {
        Ok(_) => Ok(PlatformWebhookOutcome {
            provider_id: norm_provider,
            external_event_id: event_id,
            event_kind,
            deduplicated_noop: false,
            subscription_id: sub_id,
            cycle_id,
            mandate_id,
        }),
        Err(EngineError::Conflict { .. }) => {
            if PlatformEventRepository::has_webhook_event(store, &norm_provider, &event_hash).await? {
                Ok(PlatformWebhookOutcome {
                    provider_id: norm_provider,
                    external_event_id: event_id,
                    event_kind,
                    deduplicated_noop: true,
                    subscription_id: sub_id,
                    cycle_id,
                    mandate_id,
                })
            } else {
                Err(EngineError::Conflict {
                    message: "Concurrent webhook processing conflict".to_string(),
                })
            }
        }
        Err(e) => Err(e),
    }
}
