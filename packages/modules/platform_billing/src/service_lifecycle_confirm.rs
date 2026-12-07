//! Self-serve initial checkout confirmation (`confirm_initial_checkout`).

use crate::models::{
    PlatformCryptoKeys, PlatformCycleStatus, PlatformSubscriptionState,
    TenantPlatformSubscriptionDto,
};
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{commit_pb_statements, guard_tenant_self_serve, make_audit_event};
use crate::service_lifecycle_init::sync_store_subscription_state;
use crate::validators::validate_subscription_transition;
use constant_time_eq::constant_time_eq;
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{Actor, EngineError, Paise, RequestContext, ShopId};

#[allow(clippy::too_many_arguments)]
pub async fn confirm_initial_checkout(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &PlatformCryptoKeys,
    shop_id: &ShopId,
    portal_client_secret: Option<&str>,
    payment_ref: &str,
    now_ms: i64,
) -> Result<TenantPlatformSubscriptionDto, EngineError> {
    guard_tenant_self_serve(ctx, shop_id, "platform_subscription", "update")?;
    let mut sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })?;
    if sub.state == PlatformSubscriptionState::Active {
        return Ok(sub);
    }
    validate_subscription_transition(sub.state, PlatformSubscriptionState::Active)?;

    let (stored_opt, exp_opt, domain_hash) =
        PlatformSubscriptionRepository::find_subscription_security_fields(store, shop_id)
            .await?
            .unwrap_or((None, None, None));

    let is_admin = matches!(ctx.actor, Actor::PlatformAdmin { .. });
    if !is_admin || portal_client_secret.is_some() {
        let raw_cs = portal_client_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| EngineError::Forbidden {
                resource: "platform_subscription".to_string(),
                operation: "portal_client_secret_required".to_string(),
            })?;
        let (Some(stored_hmac), Some(exp)) = (stored_opt, exp_opt) else {
            return Err(EngineError::Forbidden {
                resource: "platform_subscription".to_string(),
                operation: "invalid_or_consumed_portal_secret".to_string(),
            });
        };
        if now_ms > exp {
            return Err(EngineError::Forbidden {
                resource: "platform_subscription".to_string(),
                operation: "expired_portal_secret".to_string(),
            });
        }
        let candidate_hmac = compute_hmac_sha256_hex(
            keys.hmac_index_key.expose_secret().as_bytes(),
            format!("pb_cs:{shop_id}:{}:{raw_cs}", sub.id).as_bytes(),
        )?;
        if !constant_time_eq(stored_hmac.as_bytes(), candidate_hmac.as_bytes()) {
            return Err(EngineError::Forbidden {
                resource: "platform_subscription".to_string(),
                operation: "invalid_portal_secret".to_string(),
            });
        }
    }

    let mut cyc = PlatformCycleRepository::find_latest_cycle_for_sub(store, shop_id, &sub.id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_cycle".to_string(),
            id: sub.id.to_string(),
        })?;
    let expected_sub_ver = sub.version;
    let expected_cyc_ver = cyc.version;
    cyc.status = PlatformCycleStatus::Paid;
    cyc.amount_paid_minor = cyc.total_due_minor;
    cyc.provider_payment_ref = Some(payment_ref.trim().to_string());
    cyc.paid_at_ms = Some(now_ms);
    cyc.updated_at_ms = now_ms;

    let mut stmts = Vec::with_capacity(4);
    if let Some(mut inv) =
        PlatformCycleRepository::find_invoice_by_cycle(store, shop_id, &cyc.id).await?
    {
        let inv_ver = inv.version;
        inv.outstanding_minor = Paise::ZERO;
        inv.status = "PAID".to_string();
        inv.paid_at_ms = Some(now_ms);
        inv.updated_at_ms = now_ms;
        stmts.push(PlatformCycleRepository::update_invoice_settlement_stmt(&inv, inv_ver));
    }

    sub.state = PlatformSubscriptionState::Active;
    sub.halted_at_ms = None;
    sub.halt_reason = None;
    sub.updated_at_ms = now_ms;

    stmts.push(PlatformCycleRepository::update_cycle_stmt(&cyc, expected_cyc_ver));
    stmts.push(PlatformSubscriptionRepository::update_subscription_stmt(
        &sub, expected_sub_ver,
    )?);
    stmts.push(PlatformSubscriptionRepository::update_subscription_security_stmt(
        shop_id,
        expected_sub_ver + 1,
        domain_hash.as_deref(),
        true,
        now_ms,
    ));

    let audit = make_audit_event(
        ctx,
        shop_id,
        "platform_subscription.activated",
        format!("Confirmed checkout payment ref '{payment_ref}'"),
        json!({ "subscription_id": sub.id, "cycle_id": cyc.id }),
        now_ms,
    );
    commit_pb_statements(
        store,
        sink,
        ctx,
        stmts,
        Some(audit),
        PlatformBillingEvent::SubscriptionActivated {
            subscription_id: sub.id.clone(),
            plan_key: sub.plan_key.clone(),
        },
        now_ms,
    )
    .await?;

    sync_store_subscription_state(store_db, sink, ctx, shop_id, PlatformSubscriptionState::Active, now_ms).await?;

    PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })
}
