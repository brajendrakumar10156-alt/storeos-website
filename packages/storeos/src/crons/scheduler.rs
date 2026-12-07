//! Unified Cron Scheduler (`Every2Mins`, `Hourly`, `DailyIstMidnight`)
//! draining D1 transactional outbox + quota counters, expiring stuck `heavy_jobs`,
//! reaping stale cart/inventory holds, cleaning expired locks/idempotency rows, and
//! sweeping platform SaaS subscription billing cycles.

use crate::adapters::outbox_dispatcher::HybridOutboxCoordinator;
use crate::state::LocalEnv;
use serde::{Deserialize, Serialize};
use std::rc::Rc;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::EngineError;

const RETENTION_35_DAYS_MS: i64 = 35 * 86_400 * 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CronJob {
    Every2Mins,
    Hourly,
    DailyIstMidnight,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronTickReport {
    pub outbox_dispatched: u64,
    pub quota_flushed: bool,
    pub reaped_reservations: u64,
    pub expired_heavy_jobs: u64,
    pub cleaned_idempotency: u64,
    pub billing_swept: bool,
}

pub async fn run_cron_tick(
    env: &Rc<LocalEnv>,
    job: CronJob,
    now_ms: i64,
) -> Result<CronTickReport, EngineError> {
    let mut report = CronTickReport::default();

    match job {
        CronJob::Every2Mins => {
            let eff = env.effective_route().await?;
            let batch = HybridOutboxCoordinator::drain_pending(
                env.store(),
                &env.outbox_free,
                eff.outbox_mode,
                env.config.outbox_batch_limit,
                env.config.outbox_max_attempts,
                now_ms,
            )
            .await?;
            report.outbox_dispatched = u64::from(batch.dispatched);
            let _ = env
                .quota_detector
                .flush_now(env.store(), "global", now_ms)
                .await?;
            report.quota_flushed = true;
        }
        CronJob::Hourly => {
            let exp_res = env
                .store()
                .exec_batch_atomic(vec![
                    SqlStmt::new(
                        "UPDATE heavy_jobs
                         SET job_state = 'EXPIRED',
                             job_version = job_version + 1,
                             updated_at_ms = ?
                         WHERE job_state IN ('QUEUED', 'DISPATCHED')
                           AND expires_at_ms <= ?
                         RETURNING id",
                        vec![now_ms.into(), now_ms.into()],
                    ),
                    SqlStmt::new(
                        "DELETE FROM orchestrator_locks WHERE expires_at_ms <= ?",
                        vec![now_ms.into()],
                    ),
                    SqlStmt::new(
                        "DELETE FROM orchestrator_kv_idempotency WHERE expires_at_ms <= ?",
                        vec![now_ms.into()],
                    ),
                ])
                .await?;

            if let Some(r0) = exp_res.first() {
                report.expired_heavy_jobs = u64::try_from(r0.rows.len()).unwrap_or(0);
            }
            let cleaned_locks = exp_res.get(1).map_or(0, |r| r.rows_affected);
            let cleaned_idem = exp_res.get(2).map_or(0, |r| r.rows_affected);
            report.cleaned_idempotency = cleaned_locks.saturating_add(cleaned_idem);

            #[cfg(feature = "surface-commerce")]
            {
                report.reaped_reservations = reap_expired_holds_across_shops(env, now_ms).await?;
            }
        }
        CronJob::DailyIstMidnight => {
            let cutoff = now_ms.saturating_sub(RETENTION_35_DAYS_MS);
            let prune_res = env
                .store()
                .exec_batch_atomic(vec![
                    SqlStmt::new(
                        "DELETE FROM outbox_events WHERE status = 'DISPATCHED' AND created_at_ms <= ?",
                        vec![cutoff.into()],
                    ),
                    SqlStmt::new(
                        "DELETE FROM orchestrator_locks WHERE expires_at_ms <= ?",
                        vec![now_ms.into()],
                    ),
                    SqlStmt::new(
                        "DELETE FROM orchestrator_kv_idempotency WHERE expires_at_ms <= ?",
                        vec![now_ms.into()],
                    ),
                ])
                .await?;
            let cleaned_a = prune_res.get(1).map_or(0, |r| r.rows_affected);
            let cleaned_b = prune_res.get(2).map_or(0, |r| r.rows_affected);
            report.cleaned_idempotency = cleaned_a.saturating_add(cleaned_b);

            #[cfg(feature = "surface-billing-ops")]
            {
                report.billing_swept = run_platform_billing_daily_sweep(env, now_ms).await?;
            }
        }
    }

    Ok(report)
}

#[cfg(feature = "surface-commerce")]
async fn reap_expired_holds_across_shops(
    env: &LocalEnv,
    now_ms: i64,
) -> Result<u64, EngineError> {
    use serde_json::Value;
    use storeos_inventory::InventoryService;
    use storeos_kernel::types::{Actor, CurrencyCode, RequestContext, ShopId, SubscriptionState};

    let shop_rows = env
        .store()
        .query_all(
            "SELECT DISTINCT shop_id FROM reservation_items
             WHERE status = 'ACTIVE' AND expires_at_ms <= ? AND deleted_at_ms IS NULL
             LIMIT 50",
            vec![now_ms.into()],
        )
        .await?;

    let mut total = 0_u64;
    for row in &shop_rows.rows {
        let Some(raw_shop) = row.get("shop_id").and_then(Value::as_str) else {
            continue;
        };
        let Ok(shop_id) = ShopId::parse(raw_shop) else {
            continue;
        };
        let sys_ctx = RequestContext::try_new(
            shop_id.clone(),
            Actor::SystemJob {
                shop_id: Some(shop_id),
                job_name: "cron_hourly_reap".to_string(),
            },
            CurrencyCode::INR,
            SubscriptionState::Active,
        )?;
        let count = InventoryService::reap_expired_reservations(
            env.store(),
            &env.event_sink,
            &sys_ctx,
            50,
            now_ms,
        )
        .await?;
        total = total.saturating_add(u64::try_from(count).unwrap_or(0));
    }
    Ok(total)
}

#[cfg(feature = "surface-billing-ops")]
async fn run_platform_billing_daily_sweep(
    env: &Rc<LocalEnv>,
    now_ms: i64,
) -> Result<bool, EngineError> {
    use crate::adapters::lock_store::OwnedLocalLockStore;
    use storeos_kernel::types::{Actor, CurrencyCode, RequestContext, ShopId, SubscriptionState, UserId};
    use storeos_locking::LockCoordinator;
    use storeos_platform_billing::PlatformBillingService;

    let plat_ctx = RequestContext::try_new(
        ShopId::new(),
        Actor::PlatformAdmin {
            user_id: UserId::new(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )?
    .with_platform_permissions(vec![
        "platform_controls:read".to_string(),
        "platform_plan:read".to_string(),
        "platform_subscription:read".to_string(),
        "platform_subscription:update".to_string(),
        "platform_cycle:read".to_string(),
        "platform_cycle:create".to_string(),
        "platform_cycle:update".to_string(),
        "platform_invoice:create".to_string(),
        "platform_invoice:read".to_string(),
        "platform_wallet:update".to_string(),
        "store:update".to_string(),
    ]);

    let lock_store = Rc::new(OwnedLocalLockStore(Rc::clone(env)));
    let coord = LockCoordinator::new(lock_store);
    let _summary = PlatformBillingService::run_billing_sweep(
        env.billing(),
        Some(env.store()),
        Some(&coord),
        &env.event_sink,
        &plat_ctx,
        now_ms,
    )
    .await?;

    Ok(true)
}
