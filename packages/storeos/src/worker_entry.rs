//! Cloudflare Workers Edge WASM Entrypoints (`#[event(fetch)]`, `#[event(scheduled)]`,
//! `#[event(queue)]`) bridging D1 SQL pools into the gateway `build_router`.

use crate::adapters::d1_sql_store::D1SqlStore;
use crate::adapters::outbox_dispatcher::HybridOutboxCoordinator;
use crate::crons::scheduler::{run_cron_tick, CronJob};
use crate::gateway::GatewayConfig;
use crate::migrations_runner::UnifiedMigrationRunner;
use crate::runtime::config::OrchestratorConfig;
use crate::state::AppState;
use axum::body::Body;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use storeos_kernel::types::SecretString;
use tower_service::Service;
use worker::d1::D1Database;
use worker::send::SendFuture;
use worker::{event, Context, Date, Env, HttpRequest, MessageBatch, Result, ScheduleContext, ScheduledEvent};

static EDGE_MIGRATED: AtomicBool = AtomicBool::new(false);

fn current_edge_now_ms() -> i64 {
    i64::try_from(Date::now().as_millis()).unwrap_or(0)
}

fn read_secret_or_var(env: &Env, key: &str) -> Result<SecretString> {
    if let Ok(sec) = env.secret(key) {
        let s = sec.to_string();
        if !s.trim().is_empty() {
            return Ok(SecretString::new(s));
        }
    }
    if let Ok(var) = env.var(key) {
        let s = var.to_string();
        if !s.trim().is_empty() {
            return Ok(SecretString::new(s));
        }
    }
    Err(worker::Error::RustError(format!(
        "Missing required secret/var binding: {key}"
    )))
}

fn resolve_d1_binding_or_primary(env: &Env, name: &str, fallback: &str) -> Result<D1Database> {
    match env.d1(name) {
        Ok(db) => Ok(db),
        Err(_) => env.d1(fallback),
    }
}

fn resolve_orchestrator_config(env: &Env) -> OrchestratorConfig {
    match env.var("ORCHESTRATOR_TIER").ok().map(|v| v.to_string()) {
        Some(t) if t.eq_ignore_ascii_case("cf_paid5") || t.eq_ignore_ascii_case("cf_paid_5") => {
            OrchestratorConfig::for_cf_paid_5()
        }
        Some(t)
            if t.eq_ignore_ascii_case("self_hosted_vps") || t.eq_ignore_ascii_case("vps") =>
        {
            OrchestratorConfig::for_vps()
        }
        _ => OrchestratorConfig::for_cf_free(),
    }
}

fn build_edge_app_state(env: &Env, now_ms: i64) -> Result<AppState> {
    let store_d1 = env.d1("STORE_DB")?;
    let billing_d1 = resolve_d1_binding_or_primary(env, "BILLING_DB", "STORE_DB")?;
    let mail_d1 = resolve_d1_binding_or_primary(env, "MAIL_DB", "STORE_DB")?;
    let jwt_secret = read_secret_or_var(env, "JWT_SECRET")?;
    let webhook_secret = read_secret_or_var(env, "WEBHOOK_SECRET")?;
    let config = resolve_orchestrator_config(env);

    Ok(AppState::from_cloudflare_d1(
        D1SqlStore::new(store_d1),
        D1SqlStore::new(billing_d1),
        D1SqlStore::new(mail_d1),
        config,
        jwt_secret,
        webhook_secret,
        now_ms,
    ))
}

async fn ensure_edge_migrated(state: &AppState, now_ms: i64) -> Result<()> {
    if EDGE_MIGRATED.load(Ordering::Acquire) {
        return Ok(());
    }
    let res = SendFuture::new(state.try_run_local(move |env| {
        Box::pin(async move {
            let _ = UnifiedMigrationRunner::ensure_store_migrated(env.store(), now_ms).await?;
            let _ = UnifiedMigrationRunner::ensure_billing_migrated(env.billing(), now_ms).await?;
            #[cfg(feature = "surface-billing-ops")]
            {
                let _ = UnifiedMigrationRunner::ensure_mail_migrated(env.mail(), now_ms).await?;
            }
            Ok::<(), storeos_kernel::types::EngineError>(())
        })
    }))
    .await
    .map_err(|e| worker::Error::RustError(e.to_string()))?;

    res.map_err(|e| worker::Error::RustError(e.to_string()))?;
    EDGE_MIGRATED.store(true, Ordering::Release);
    Ok(())
}

#[event(fetch)]
pub async fn fetch(
    req: HttpRequest,
    env: Env,
    _ctx: Context,
) -> Result<http::Response<Body>> {
    let now_ms = current_edge_now_ms();
    let state = build_edge_app_state(&env, now_ms)?;
    ensure_edge_migrated(&state, now_ms).await?;

    let axum_req = req.map(Body::new);
    let mut router = crate::build_router(state, GatewayConfig::default());
    let resp = match SendFuture::new(router.call(axum_req)).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    Ok(resp)
}

#[event(scheduled)]
pub async fn scheduled(event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    let now_ms = current_edge_now_ms();
    let Ok(state) = build_edge_app_state(&env, now_ms) else {
        return;
    };
    if ensure_edge_migrated(&state, now_ms).await.is_err() {
        return;
    }
    let job = match event.cron().as_str() {
        "0 * * * *" => CronJob::Hourly,
        "30 18 * * *" => CronJob::DailyIstMidnight,
        _ => CronJob::Every2Mins,
    };
    let _ = SendFuture::new(state.try_run_local(move |local_env| {
        Box::pin(async move { run_cron_tick(&local_env, job, now_ms).await })
    }))
    .await;
}

#[event(queue)]
pub async fn queue(batch: MessageBatch<Value>, env: Env, _ctx: Context) -> Result<()> {
    let now_ms = current_edge_now_ms();
    let state = build_edge_app_state(&env, now_ms)?;
    ensure_edge_migrated(&state, now_ms).await?;

    let drain_res = SendFuture::new(state.try_run_local(move |local_env| {
        Box::pin(async move {
            let eff = local_env.effective_route().await?;
            HybridOutboxCoordinator::drain_pending(
                local_env.store(),
                &local_env.outbox_free,
                eff.outbox_mode,
                local_env.config.outbox_batch_limit,
                local_env.config.outbox_max_attempts,
                now_ms,
            )
            .await
        })
    }))
    .await
    .map_err(|e| worker::Error::RustError(e.to_string()))?;

    match drain_res {
        Ok(_) => {
            batch.ack_all();
            Ok(())
        }
        Err(e) => Err(worker::Error::RustError(e.to_string())),
    }
}
