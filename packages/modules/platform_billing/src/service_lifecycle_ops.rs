//! Entitlement Overrides, Cancel, Non-Blind Unhalt (`PAST_DUE_GRACE`/`TRIAL`/`ACTIVE`) & Clone Shield.

use crate::inputs::UpdateEntitlementOverridesInput;
use crate::models::{
    PlatformCryptoKeys, PlatformCycleStatus, PlatformSubscriptionState,
    TenantEntitlementOverridesDto, TenantPlatformSubscriptionDto,
};
use crate::repository_cycles::PlatformCycleRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{
    commit_pb_named_mutation, commit_pb_statements, compute_domain_binding_hash,
    guard_operator_write, guard_tenant_self_serve, make_audit_event,
};
use crate::service_lifecycle_init::sync_store_subscription_state;
use crate::validators::validate_subscription_transition;
use constant_time_eq::constant_time_eq;
use serde_json::json;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{Actor, EngineError, Paise, RequestContext, ShopId};
use storeos_mod_common::{billing_math::DAY_MS, clean_metadata_map};

pub async fn update_entitlement_overrides(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpdateEntitlementOverridesInput,
    now_ms: i64,
) -> Result<TenantEntitlementOverridesDto, EngineError> {
    guard_operator_write(ctx, "platform_subscription", "update")?;
    let mut ov = PlatformSubscriptionRepository::find_overrides_by_shop(store, &input.shop_id)
        .await?
        .unwrap_or_else(|| TenantEntitlementOverridesDto {
            shop_id: input.shop_id.clone(),
            extra_staff: 0,
            extra_products: 0,
            extra_locations: 0,
            extra_custom_domains: 0,
            extra_webhooks: 0,
            extra_b2_bytes: 0,
            extra_d1_writes: 0,
            extra_ai_builds: 0,
            extra_ai_tokens: 0,
            custom_quotas: BTreeMap::new(),
            feature_overrides: BTreeMap::new(),
            override_gmv_fee_bps: None,
            flex_overage_enabled: false,
            flex_overage_cap_minor: Paise::ZERO,
            allow_overage_from_wallet: true,
            no_dunning_followup: false,
            version: 1,
            updated_at_ms: now_ms,
        });

    if let Some(v) = input.extra_staff { ov.extra_staff = v; }
    if let Some(v) = input.extra_products { ov.extra_products = v; }
    if let Some(v) = input.extra_locations { ov.extra_locations = v; }
    if let Some(v) = input.extra_custom_domains { ov.extra_custom_domains = v; }
    if let Some(v) = input.extra_webhooks { ov.extra_webhooks = v; }
    if let Some(v) = input.extra_b2_bytes { ov.extra_b2_bytes = v; }
    if let Some(v) = input.extra_d1_writes { ov.extra_d1_writes = v; }
    if let Some(v) = input.extra_ai_builds { ov.extra_ai_builds = v; }
    if let Some(v) = input.extra_ai_tokens { ov.extra_ai_tokens = v; }
    if let Some(q) = input.custom_quotas { ov.custom_quotas = q; }
    if let Some(f) = input.feature_overrides { ov.feature_overrides = f; }
    if let Some(bps_opt) = input.override_gmv_fee_bps {
        if let Some(bps) = bps_opt
            && bps > 10_000
        {
            return Err(EngineError::Validation {
                code: "INVALID_FEE_BPS",
                message: "fee bps <= 10000".into(),
            });
        }
        ov.override_gmv_fee_bps = bps_opt;
    }
    if let Some(v) = input.flex_overage_enabled { ov.flex_overage_enabled = v; }
    if let Some(v) = input.flex_overage_cap_minor {
        v.validate_d1_safe()?;
        ov.flex_overage_cap_minor = v;
    }
    if let Some(v) = input.allow_overage_from_wallet { ov.allow_overage_from_wallet = v; }
    if let Some(v) = input.no_dunning_followup { ov.no_dunning_followup = v; }
    ov.updated_at_ms = now_ms;

    let stmt = PlatformSubscriptionRepository::upsert_overrides_stmt(&ov)?;
    let audit = make_audit_event(
        ctx,
        &ov.shop_id,
        "platform_subscription.overrides_updated",
        "Updated tenant entitlement & overage overrides",
        json!({ "shop_id": ov.shop_id }),
        now_ms,
    );
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        ("platform_billing.overrides_updated", json!({ "shop_id": ov.shop_id })),
        now_ms,
    )
    .await?;
    PlatformSubscriptionRepository::find_overrides_by_shop(store, &input.shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_entitlement_overrides".to_string(),
            id: input.shop_id.to_string(),
        })
}

#[allow(clippy::too_many_arguments)]
pub async fn cancel_tenant_subscription(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    shop_id: &ShopId,
    expected_version: i64,
    at_period_end: bool,
    reason: Option<String>,
    now_ms: i64,
) -> Result<TenantPlatformSubscriptionDto, EngineError> {
    guard_tenant_self_serve(ctx, shop_id, "platform_subscription", "update")?;
    let mut sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })?;
    if sub.version != expected_version {
        return Err(EngineError::Conflict {
            message: "Subscription version mismatch".to_string(),
        });
    }
    let clean_reason = reason.map(|r| r.trim().to_string()).filter(|s| !s.is_empty());
    if at_period_end {
        sub.cancel_at_period_end = true;
        sub.cancel_reason = clean_reason;
    } else {
        validate_subscription_transition(sub.state, PlatformSubscriptionState::Canceled)?;
        sub.state = PlatformSubscriptionState::Canceled;
        sub.canceled_at_ms = Some(now_ms);
        sub.cancel_reason = clean_reason;
    }
    sub.updated_at_ms = now_ms;
    let stmt = PlatformSubscriptionRepository::update_subscription_stmt(&sub, expected_version)?;
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        None,
        (
            "platform_billing.subscription_canceled",
            json!({ "shop_id": shop_id, "at_period_end": at_period_end }),
        ),
        now_ms,
    )
    .await?;
    if !at_period_end {
        sync_store_subscription_state(store_db, sink, ctx, shop_id, PlatformSubscriptionState::Canceled, now_ms).await?;
    }
    PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".into(),
            id: shop_id.to_string(),
        })
}

#[allow(clippy::too_many_arguments)]
pub async fn unhalt_tenant(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    shop_id: &ShopId,
    expected_version: i64,
    reason: &str,
    extend_grace_days: Option<u32>,
    now_ms: i64,
) -> Result<TenantPlatformSubscriptionDto, EngineError> {
    guard_operator_write(ctx, "platform_subscription", "update")?;
    let mut sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })?;
    if sub.version != expected_version {
        return Err(EngineError::Conflict {
            message: "Subscription version mismatch".to_string(),
        });
    }
    if sub.state != PlatformSubscriptionState::Halted {
        return Err(EngineError::InvalidStateTransition {
            entity: "tenant_platform_subscription",
            from: sub.state.as_str().to_string(),
            to: "UNHALT".to_string(),
        });
    }

    let latest_cycle = PlatformCycleRepository::find_latest_cycle_for_sub(store, shop_id, &sub.id).await?;
    let has_unpaid_cycle = sub.receivable_balance_minor.0 > 0
        || latest_cycle.as_ref().is_some_and(|c| {
            !matches!(
                c.status,
                PlatformCycleStatus::Paid | PlatformCycleStatus::Credited | PlatformCycleStatus::Voided
            ) && c.total_due_minor.0 > c.amount_paid_minor.0
        });

    let next_state = if has_unpaid_cycle {
        if let Some(days) = extend_grace_days {
            sub.grace_ends_at_ms = Some(
                now_ms
                    .checked_add(i64::from(days.max(1)) * DAY_MS)
                    .ok_or(EngineError::MathOverflow)?,
            );
            PlatformSubscriptionState::PastDueGrace
        } else if sub.grace_ends_at_ms.is_some_and(|g| g > now_ms) {
            PlatformSubscriptionState::PastDueGrace
        } else {
            return Err(EngineError::Validation {
                code: "UNPAID_CYCLE_REQUIRES_SETTLEMENT",
                message: "Cannot unhalt tenant with unpaid cycle after grace expiry without extend_grace_days or payment".to_string(),
            });
        }
    } else if sub.trial_ends_at_ms.is_some_and(|t| t > now_ms) {
        PlatformSubscriptionState::Trial
    } else {
        PlatformSubscriptionState::Active
    };

    validate_subscription_transition(sub.state, next_state)?;
    sub.state = next_state;
    sub.halted_at_ms = None;
    sub.halt_reason = None;
    let (mut meta_map, _) = clean_metadata_map(Some(sub.metadata.clone()))?;
    meta_map.insert("last_unhalt_reason".to_string(), json!(reason.trim()));
    sub.metadata = meta_map;
    sub.updated_at_ms = now_ms;

    let stmt = PlatformSubscriptionRepository::update_subscription_stmt(&sub, expected_version)?;
    let audit = make_audit_event(
        ctx,
        shop_id,
        "platform_subscription.unhalted",
        format!("Unhalted tenant -> {} ({reason})", next_state.as_str()),
        json!({ "next_state": next_state.as_str(), "reason": reason }),
        now_ms,
    );
    commit_pb_statements(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        PlatformBillingEvent::TenantUnhalted {
            subscription_id: sub.id.clone(),
            next_state: next_state.as_str().to_string(),
        },
        now_ms,
    )
    .await?;
    sync_store_subscription_state(store_db, sink, ctx, shop_id, next_state, now_ms).await?;

    PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })
}

#[allow(clippy::too_many_arguments)]
pub async fn on_store_domain_changed(
    store: &dyn SqlStore,
    store_db: Option<&dyn SqlStore>,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &PlatformCryptoKeys,
    shop_id: &ShopId,
    new_host: &str,
    now_ms: i64,
) -> Result<TenantPlatformSubscriptionDto, EngineError> {
    guard_tenant_self_serve(ctx, shop_id, "platform_subscription", "update")?;
    let mut sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })?;
    let new_hash = compute_domain_binding_hash(&keys.hmac_index_key, new_host)?;
    let (_, _, existing_hash_opt) =
        PlatformSubscriptionRepository::find_subscription_security_fields(store, shop_id)
            .await?
            .unwrap_or((None, None, None));

    let is_admin = matches!(ctx.actor, Actor::PlatformAdmin { .. });
    if existing_hash_opt.is_none() || is_admin {
        let stmt = PlatformSubscriptionRepository::update_subscription_security_stmt(
            shop_id,
            sub.version,
            Some(&new_hash),
            false,
            now_ms,
        );
        commit_pb_named_mutation(
            store,
            sink,
            ctx,
            vec![stmt],
            None,
            ("platform_billing.domain_binding_updated", json!({ "shop_id": shop_id })),
            now_ms,
        )
        .await?;
        return PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "tenant_platform_subscription".into(),
                id: shop_id.to_string(),
            });
    }

    if let Some(existing) = existing_hash_opt
        && !constant_time_eq(existing.as_bytes(), new_hash.as_bytes())
    {
        let expected_ver = sub.version;
        validate_subscription_transition(sub.state, PlatformSubscriptionState::Halted)?;
        sub.state = PlatformSubscriptionState::Halted;
        sub.halted_at_ms = Some(now_ms);
        sub.halt_reason = Some("CLONE_DOMAIN_MISMATCH".to_string());
        sub.updated_at_ms = now_ms;
        let stmt = PlatformSubscriptionRepository::update_subscription_stmt(&sub, expected_ver)?;
        let audit = make_audit_event(
            ctx,
            shop_id,
            "platform_subscription.clone_shield_halt",
            format!("Clone shield halted tenant on unexpected host '{new_host}'"),
            json!({ "shop_id": shop_id, "reason": "CLONE_DOMAIN_MISMATCH" }),
            now_ms,
        );
        commit_pb_statements(
            store,
            sink,
            ctx,
            vec![stmt],
            Some(audit),
            PlatformBillingEvent::TenantHalted {
                subscription_id: sub.id.clone(),
                reason: "CLONE_DOMAIN_MISMATCH".to_string(),
            },
            now_ms,
        )
        .await?;
        sync_store_subscription_state(store_db, sink, ctx, shop_id, PlatformSubscriptionState::Halted, now_ms).await?;
    }

    PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })
}
