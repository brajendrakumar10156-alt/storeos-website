//! Atomic quota enforcement (`Included -> Prepaid Wallet -> Capped Postpaid Flex -> Denied`)
//! & real-time usage summary (`service_quotas.rs`).

use crate::engine_quotas::{
    compute_overage_charge_minor, resolve_effective_quota_limit, resolve_period_window,
};
use crate::inputs::ConsumeQuotaInput;
use crate::models::PlatformSubscriptionState;
use crate::models_ops::{
    PlatformUsageSummaryDto, PlatformUsageWalletDto, PlatformWalletEntryDto, QuotaDecision,
    ResourceUsageItemDto,
};
use crate::repository::PlatformBillingRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::repository_wallets::{PlatformWalletRepository, UsageEventInsert};
use crate::service_helpers::{
    commit_pb_named_mutation, commit_pb_statements, guard_tenant_self_serve, make_audit_event,
};
use crate::validators::validate_resource_key;
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{
    EngineError, LinearizableKey, Paise, PlatformUsageWalletId, RequestContext, ShopId, UlidId,
};
use storeos_locking::LockCoordinator;

fn calc_retry_after_secs(reset_at_ms: i64, now_ms: i64) -> u64 {
    if reset_at_ms <= now_ms {
        return 60;
    }
    ((reset_at_ms - now_ms) / 1_000).max(1) as u64
}

async fn consume_quota_inner(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: &ConsumeQuotaInput,
    resource_key: &str,
    now_ms: i64,
) -> Result<QuotaDecision, EngineError> {
    if let Some(cached_raw) = PlatformWalletRepository::find_usage_event_by_idem(
        store,
        &input.shop_id,
        &input.idempotency_key,
    )
    .await?
    {
        return serde_json::from_str(&cached_raw)
            .map_err(|e| EngineError::Permanent(format!("Corrupt cached quota decision: {e}")));
    }

    let sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, &input.shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: input.shop_id.to_string(),
        })?;
    if !matches!(
        sub.state,
        PlatformSubscriptionState::Active
            | PlatformSubscriptionState::Trial
            | PlatformSubscriptionState::PastDueGrace
    ) {
        return Err(EngineError::Forbidden {
            resource: "platform_quota".to_string(),
            operation: format!("subscription_state_{}_blocked", sub.state.as_str()),
        });
    }

    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;
    if (resource_key.starts_with("ai_") && !ctrl.allow_ai_generation)
        || (resource_key == "max_custom_domains" && !ctrl.allow_custom_domains)
    {
        return Err(EngineError::Forbidden {
            resource: "platform_quota".to_string(),
            operation: "global_kill_switch_active".to_string(),
        });
    }

    let overrides = PlatformSubscriptionRepository::find_overrides_by_shop(store, &input.shop_id).await?;
    let limit = resolve_effective_quota_limit(&sub.plan_snapshot, overrides.as_ref(), resource_key);
    let (period_key, reset_at_ms) =
        resolve_period_window(resource_key, now_ms, sub.timezone_offset_secs)?;
    let existing_period =
        PlatformWalletRepository::find_usage_period(store, &input.shop_id, &period_key, resource_key)
            .await?;
    let (used_before, billed_overage_before) = existing_period
        .as_ref()
        .map_or((0, 0), |r| (r.used_units, r.billed_overage_units));
    let new_used = used_before
        .checked_add(input.units)
        .ok_or(EngineError::MathOverflow)?;

    if limit < 0 || new_used <= limit {
        let remaining = if limit < 0 { -1 } else { limit.saturating_sub(new_used) };
        let decision = QuotaDecision::Allowed {
            resource_key: resource_key.to_string(),
            period_key: period_key.clone(),
            limit,
            used: new_used,
            remaining,
            reset_at_ms,
        };
        let dec_json =
            serde_json::to_string(&decision).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let period_stmt = match existing_period {
            Some(ref row) => PlatformWalletRepository::update_usage_period_occ_stmt(
                &row.id,
                &input.shop_id,
                row.version,
                new_used,
                billed_overage_before,
                now_ms,
            ),
            None => PlatformWalletRepository::upsert_usage_period_stmt(
                &input.shop_id,
                &period_key,
                resource_key,
                new_used,
                billed_overage_before,
                now_ms,
            ),
        };
        let ev_stmt = PlatformWalletRepository::insert_usage_event_stmt(&UsageEventInsert {
            shop_id: &input.shop_id,
            idempotency_key: &input.idempotency_key,
            resource_key,
            period_key: &period_key,
            units: input.units,
            charged_minor: 0,
            decision_json: &dec_json,
            metadata: &input.metadata,
            now_ms,
        })?;
        commit_pb_named_mutation(
            store,
            sink,
            ctx,
            vec![period_stmt, ev_stmt],
            None,
            ("platform_billing.quota_consumed", json!({ "shop_id": input.shop_id, "resource": resource_key })),
            now_ms,
        )
        .await?;
        return Ok(decision);
    }

    // Exceeds included quota -> inspect overage rate, decoupled Prepaid Wallet & Capped Postpaid Flex
    let total_over = new_used.saturating_sub(limit).max(0);
    let already_covered = billed_overage_before.max(used_before.saturating_sub(limit).max(0));
    let newly_over_units = total_over.saturating_sub(already_covered).max(0);
    let new_billed_overage = billed_overage_before
        .checked_add(newly_over_units)
        .ok_or(EngineError::MathOverflow)?;

    let overage_spec = sub.plan_snapshot.overage_rates.get(resource_key);
    let charge_opt = overage_spec
        .map(|spec| compute_overage_charge_minor(spec, sub.currency_code, newly_over_units))
        .transpose()?;

    if let Some(charge_minor) = charge_opt {
        let allow_wallet = overrides.as_ref().is_none_or(|o| o.allow_overage_from_wallet);
        let flex_enabled = overrides.as_ref().is_some_and(|o| o.flex_overage_enabled);
        let flex_cap = overrides.as_ref().map_or(Paise::ZERO, |o| o.flex_overage_cap_minor);

        let existing_wallet = PlatformWalletRepository::get_wallet_by_shop(store, &input.shop_id).await?;
        let mut wallet = existing_wallet.unwrap_or_else(|| PlatformUsageWalletDto {
            id: PlatformUsageWalletId::new(),
            shop_id: input.shop_id.clone(),
            currency_code: sub.currency_code,
            balance_minor: Paise::ZERO,
            reserved_minor: Paise::ZERO,
            current_period_overage_minor: Paise::ZERO,
            low_balance_threshold_minor: Paise::ZERO,
            version: 0,
            updated_at_ms: now_ms,
        });

        let paid_from_source = if allow_wallet && wallet.balance_minor.0 >= charge_minor.0 {
            wallet.balance_minor = Paise(wallet.balance_minor.0.saturating_sub(charge_minor.0));
            wallet.updated_at_ms = now_ms;
            Some("PREPAID_WALLET")
        } else if flex_enabled
            && wallet
                .current_period_overage_minor
                .0
                .checked_add(charge_minor.0)
                .is_some_and(|tot| tot <= flex_cap.0)
        {
            wallet.current_period_overage_minor =
                Paise(wallet.current_period_overage_minor.0 + charge_minor.0);
            wallet.updated_at_ms = now_ms;
            Some("POSTPAID_FLEX")
        } else {
            None
        };

        if let Some(billing_source) = paid_from_source {
            let decision = QuotaDecision::AllowedFromOverageWallet {
                resource_key: resource_key.to_string(),
                period_key: period_key.clone(),
                charged_minor: charge_minor,
                billing_source: billing_source.to_string(),
                remaining_wallet_minor: wallet.balance_minor,
                reset_at_ms,
            };
            let dec_json = serde_json::to_string(&decision)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            let mut stmts = Vec::with_capacity(4);
            if wallet.version == 0 {
                wallet.version = 1;
                stmts.push(PlatformWalletRepository::insert_wallet_stmt(&wallet));
            } else {
                let v = wallet.version;
                stmts.push(PlatformWalletRepository::update_wallet_balances_stmt(&wallet, v));
            }
            stmts.push(PlatformWalletRepository::insert_wallet_entry_stmt(
                &PlatformWalletEntryDto {
                    id: format!("we_{}", UlidId::new()),
                    shop_id: input.shop_id.clone(),
                    wallet_id: wallet.id.clone(),
                    entry_kind: if billing_source == "PREPAID_WALLET" {
                        "USAGE_DEBIT".to_string()
                    } else {
                        "POSTPAID_FLEX_ACCUM".to_string()
                    },
                    idempotency_key: format!("we_q:{}", input.idempotency_key),
                    resource_key: Some(resource_key.to_string()),
                    units_delta: newly_over_units,
                    amount_minor: if billing_source == "PREPAID_WALLET" {
                        -charge_minor.0
                    } else {
                        charge_minor.0
                    },
                    balance_after_minor: wallet.balance_minor,
                    reference_id: None,
                    note: Some(format!("{billing_source} overage ({newly_over_units} units)")),
                    created_at_ms: now_ms,
                },
            ));
            stmts.push(match existing_period {
                Some(ref row) => PlatformWalletRepository::update_usage_period_occ_stmt(
                    &row.id,
                    &input.shop_id,
                    row.version,
                    new_used,
                    new_billed_overage,
                    now_ms,
                ),
                None => PlatformWalletRepository::upsert_usage_period_stmt(
                    &input.shop_id,
                    &period_key,
                    resource_key,
                    new_used,
                    new_billed_overage,
                    now_ms,
                ),
            });
            stmts.push(PlatformWalletRepository::insert_usage_event_stmt(&UsageEventInsert {
                shop_id: &input.shop_id,
                idempotency_key: &input.idempotency_key,
                resource_key,
                period_key: &period_key,
                units: input.units,
                charged_minor: charge_minor.0,
                decision_json: &dec_json,
                metadata: &input.metadata,
                now_ms,
            })?);

            commit_pb_named_mutation(
                store,
                sink,
                ctx,
                stmts,
                None,
                (
                    "platform_billing.overage_debited",
                    json!({ "shop_id": input.shop_id, "resource": resource_key, "source": billing_source }),
                ),
                now_ms,
            )
            .await?;
            return Ok(decision);
        }
    }

    // Fail-closed Denied + emit QuotaExceeded without advancing used_units
    let denied = QuotaDecision::Denied {
        resource_key: resource_key.to_string(),
        period_key: period_key.clone(),
        limit,
        used: used_before,
        reset_at_ms,
        retry_after_secs: calc_retry_after_secs(reset_at_ms, now_ms),
    };
    let dec_json = serde_json::to_string(&denied).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let ev_stmt = PlatformWalletRepository::insert_usage_event_stmt(&UsageEventInsert {
        shop_id: &input.shop_id,
        idempotency_key: &input.idempotency_key,
        resource_key,
        period_key: &period_key,
        units: input.units,
        charged_minor: 0,
        decision_json: &dec_json,
        metadata: &input.metadata,
        now_ms,
    })?;
    let audit = make_audit_event(
        ctx,
        &input.shop_id,
        "platform_quota.exceeded",
        format!("Quota exceeded for '{resource_key}' ({used_before}/{limit})"),
        json!({ "resource": resource_key, "limit": limit, "used": used_before }),
        now_ms,
    );
    commit_pb_statements(
        store,
        sink,
        ctx,
        vec![ev_stmt],
        Some(audit),
        PlatformBillingEvent::QuotaExceeded {
            resource_key: resource_key.to_string(),
            limit,
            used: used_before,
        },
        now_ms,
    )
    .await?;
    Ok(denied)
}

pub async fn check_and_consume_quota(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    lock_coord: Option<&LockCoordinator>,
    input: ConsumeQuotaInput,
    now_ms: i64,
) -> Result<QuotaDecision, EngineError> {
    guard_tenant_self_serve(ctx, &input.shop_id, "platform_quota", "write")?;
    if input.units <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_QUOTA_UNITS",
            message: "units must be positive".to_string(),
        });
    }
    if input.idempotency_key.trim().is_empty() {
        return Err(EngineError::Validation {
            code: "MISSING_IDEMPOTENCY_KEY",
            message: "idempotency_key is required for quota consumption".to_string(),
        });
    }
    let resource_key = validate_resource_key(&input.resource_key, "INVALID_RESOURCE_KEY")?;
    if let Some(coord) = lock_coord {
        let mut keys = vec![LinearizableKey::PlatformWalletDebit {
            shop_id: input.shop_id.clone(),
        }];
        if resource_key == "api_rpm" || resource_key.ends_with("_rpm") {
            keys.push(LinearizableKey::RateLimit {
                shop_id: input.shop_id.clone(),
                scope: "platform_quota".to_string(),
                subject: resource_key.clone(),
            });
        }
        coord
            .execute_with_keys(&keys, 15, |_| {
                consume_quota_inner(store, sink, ctx, &input, &resource_key, now_ms)
            })
            .await
    } else {
        consume_quota_inner(store, sink, ctx, &input, &resource_key, now_ms).await
    }
}

pub async fn get_usage_summary(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    shop_id: &ShopId,
    now_ms: i64,
) -> Result<PlatformUsageSummaryDto, EngineError> {
    guard_tenant_self_serve(ctx, shop_id, "platform_quota", "read")?;
    let sub = PlatformSubscriptionRepository::find_subscription_by_shop(store, shop_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "tenant_platform_subscription".to_string(),
            id: shop_id.to_string(),
        })?;
    let overrides = PlatformSubscriptionRepository::find_overrides_by_shop(store, shop_id).await?;
    let wallet = PlatformWalletRepository::get_wallet_by_shop(store, shop_id).await?;
    let rows = PlatformWalletRepository::list_usage_periods_for_shop(store, shop_id).await?;

    let mut items = Vec::with_capacity(rows.len());
    for (res_key, pkey, used, billed_over) in rows {
        let limit = resolve_effective_quota_limit(&sub.plan_snapshot, overrides.as_ref(), &res_key);
        let (_, reset_at_ms) = resolve_period_window(&res_key, now_ms, sub.timezone_offset_secs)?;
        let remaining = if limit < 0 { -1 } else { limit.saturating_sub(used).max(0) };
        items.push(ResourceUsageItemDto {
            resource_key: res_key,
            period_key: pkey,
            limit,
            used,
            billed_overage_units: billed_over,
            remaining,
            reset_at_ms,
        });
    }
    Ok(PlatformUsageSummaryDto {
        shop_id: shop_id.clone(),
        wallet,
        items,
    })
}
