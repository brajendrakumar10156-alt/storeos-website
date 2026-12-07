//! Switch-Flip 4-Pillar Router (`CfFree`, `CfPaid5`, `SelfHostedVps`, `AutoHybrid`)
//! persisting runtime transitions cleanly with OCC version control and zero restarts.

use crate::runtime::config::{
    kdf_profile_as_str, parse_kdf_profile, HeavyJobMode, OrchestratorConfig, OutboxMode, TierPreset,
};
use crate::runtime::quota_detector::{QuotaSeverity, QuotaStatusDto};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::security::auth_tokens::PasswordKdfProfile;
use storeos_kernel::types::EngineError;

const GLOBAL_SWITCH_ID: &str = "global";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSwitchDto {
    pub id: String,
    pub active_tier: TierPreset,
    pub outbox_mode: OutboxMode,
    pub heavy_job_mode: HeavyJobMode,
    pub password_kdf: PasswordKdfProfile,
    pub fallback_on_quota_pct: u32,
    pub switch_version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UpdateRuntimeSwitchInput {
    pub active_tier: TierPreset,
    pub outbox_mode: Option<OutboxMode>,
    pub heavy_job_mode: Option<HeavyJobMode>,
    pub password_kdf: Option<PasswordKdfProfile>,
    pub fallback_on_quota_pct: Option<u32>,
    pub expected_version: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveRuntimeRoute {
    pub active_tier: TierPreset,
    pub outbox_mode: OutboxMode,
    pub heavy_job_mode: HeavyJobMode,
    pub password_kdf: PasswordKdfProfile,
    pub quota_severity: QuotaSeverity,
    pub telemetry_shed: bool,
    pub checkout_orders_allowed: bool,
    pub storefront_cache_ttl_multiplier: u64,
    pub auto_failover_engaged: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SwitchFlipRouter;

impl SwitchFlipRouter {
    pub const fn new() -> Self {
        Self
    }

    pub async fn load_or_init(
        &self,
        store: &dyn SqlStore,
        cfg: &OrchestratorConfig,
        now_ms: i64,
    ) -> Result<RuntimeSwitchDto, EngineError> {
        if let Some(row) = store
            .query_one_opt(
                "SELECT id, active_tier, outbox_mode, heavy_job_mode, password_kdf_mode, \
                 fallback_on_quota_pct, switch_version, updated_at_ms \
                 FROM runtime_switch_state WHERE id = ?",
                vec![GLOBAL_SWITCH_ID.into()],
            )
            .await?
        {
            return parse_switch_row(&row);
        }

        let (outbox, heavy, kdf) = cfg.default_tier.default_modes();
        let fallback_pct = i64::from(cfg.fallback_on_quota_pct.clamp(1, 100));
        let stmt = SqlStmt::new(
            "INSERT OR IGNORE INTO runtime_switch_state (
                id, active_tier, outbox_mode, heavy_job_mode, password_kdf_mode,
                fallback_on_quota_pct, switch_version, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, 1, ?)",
            vec![
                GLOBAL_SWITCH_ID.into(),
                cfg.default_tier.as_str().into(),
                outbox.as_str().into(),
                heavy.as_str().into(),
                kdf_profile_as_str(kdf).into(),
                fallback_pct.into(),
                now_ms.into(),
            ],
        );
        store.exec_batch_atomic(vec![stmt]).await?;

        let row = store
            .query_one_opt(
                "SELECT id, active_tier, outbox_mode, heavy_job_mode, password_kdf_mode, \
                 fallback_on_quota_pct, switch_version, updated_at_ms \
                 FROM runtime_switch_state WHERE id = ?",
                vec![GLOBAL_SWITCH_ID.into()],
            )
            .await?
            .ok_or_else(|| {
                EngineError::Permanent("Failed to initialize runtime_switch_state row".to_string())
            })?;
        parse_switch_row(&row)
    }

    pub async fn flip_tier(
        &self,
        store: &dyn SqlStore,
        cfg: &OrchestratorConfig,
        input: UpdateRuntimeSwitchInput,
        now_ms: i64,
    ) -> Result<RuntimeSwitchDto, EngineError> {
        let current = self.load_or_init(store, cfg, now_ms).await?;
        let (def_outbox, def_heavy, def_kdf) = input.active_tier.default_modes();
        let next_outbox = input.outbox_mode.unwrap_or(def_outbox);
        let next_heavy = input.heavy_job_mode.unwrap_or(def_heavy);
        let next_kdf = input.password_kdf.unwrap_or(def_kdf);
        let next_fallback = input
            .fallback_on_quota_pct
            .unwrap_or(current.fallback_on_quota_pct)
            .clamp(1, 100);
        let target_ver = input.expected_version.unwrap_or(current.switch_version);

        let stmt = SqlStmt::new(
            "UPDATE runtime_switch_state SET
                active_tier = ?,
                outbox_mode = ?,
                heavy_job_mode = ?,
                password_kdf_mode = ?,
                fallback_on_quota_pct = ?,
                switch_version = switch_version + 1,
                updated_at_ms = ?
             WHERE id = ? AND switch_version = ?",
            vec![
                input.active_tier.as_str().into(),
                next_outbox.as_str().into(),
                next_heavy.as_str().into(),
                kdf_profile_as_str(next_kdf).into(),
                i64::from(next_fallback).into(),
                now_ms.into(),
                GLOBAL_SWITCH_ID.into(),
                target_ver.into(),
            ],
        );
        let results = store.exec_batch_atomic(vec![stmt]).await?;
        let rows_affected = results.first().map(|r| r.rows_affected).unwrap_or(0);
        if rows_affected == 0 {
            return Err(EngineError::Conflict {
                message: format!(
                    "Concurrent runtime_switch_state update conflict for expected version {target_ver}"
                ),
            });
        }
        self.load_or_init(store, cfg, now_ms).await
    }

    pub fn resolve_effective(
        &self,
        state: &RuntimeSwitchDto,
        quota: &QuotaStatusDto,
    ) -> EffectiveRuntimeRoute {
        let over_threshold = quota.max_pct >= state.fallback_on_quota_pct
            || matches!(quota.severity, QuotaSeverity::AutoProtect85);

        let auto_failover_engaged =
            state.active_tier == TierPreset::AutoHybrid && over_threshold;

        let heavy_job_mode = if auto_failover_engaged
            && state.heavy_job_mode == HeavyJobMode::GitHubActions
        {
            HeavyJobMode::CloudRunHttp
        } else {
            state.heavy_job_mode
        };

        let ttl_multiplier = match quota.severity {
            QuotaSeverity::Healthy => 1,
            QuotaSeverity::Warning75 => 2,
            QuotaSeverity::AutoProtect85 => 4,
        };

        EffectiveRuntimeRoute {
            active_tier: state.active_tier,
            outbox_mode: state.outbox_mode,
            heavy_job_mode,
            password_kdf: state.password_kdf,
            quota_severity: quota.severity,
            telemetry_shed: matches!(quota.severity, QuotaSeverity::AutoProtect85),
            checkout_orders_allowed: true,
            storefront_cache_ttl_multiplier: ttl_multiplier,
            auto_failover_engaged,
        }
    }
}

fn parse_switch_row(row: &Map<String, Value>) -> Result<RuntimeSwitchDto, EngineError> {
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(GLOBAL_SWITCH_ID)
        .to_string();
    let tier = TierPreset::parse(
        row.get("active_tier")
            .and_then(Value::as_str)
            .unwrap_or("cf_free"),
    )?;
    let outbox = OutboxMode::parse(
        row.get("outbox_mode")
            .and_then(Value::as_str)
            .unwrap_or("free_d1_outbox"),
    )?;
    let heavy = HeavyJobMode::parse(
        row.get("heavy_job_mode")
            .and_then(Value::as_str)
            .unwrap_or("github_actions"),
    )?;
    let kdf = parse_kdf_profile(
        row.get("password_kdf_mode")
            .and_then(Value::as_str)
            .unwrap_or("pbkdf2_sha256"),
    )?;
    let fallback = row
        .get("fallback_on_quota_pct")
        .and_then(Value::as_i64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(85);
    let version = row
        .get("switch_version")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    let updated_at_ms = row
        .get("updated_at_ms")
        .and_then(Value::as_i64)
        .unwrap_or(0);

    Ok(RuntimeSwitchDto {
        id,
        active_tier: tier,
        outbox_mode: outbox,
        heavy_job_mode: heavy,
        password_kdf: kdf,
        fallback_on_quota_pct: fallback,
        switch_version: version,
        updated_at_ms,
    })
}
