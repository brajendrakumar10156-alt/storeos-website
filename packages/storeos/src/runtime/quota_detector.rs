//! Proactive Platform Quota Detector (`75%` warning/cache boost, `85%` telemetry shed & failover)
//! with `WriteCoalescer` 50-op batching so D1 counter writes stay under `< 2%` overhead.

use crate::runtime::config::{HeavyJobMode, OrchestratorConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use storeos_kernel::db::{SqlStore, SqlStoreStats};
use storeos_kernel::gateway::throttle::WriteCoalescer;
use storeos_kernel::types::EngineError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSeverity {
    #[default]
    Healthy,
    Warning75,
    AutoProtect85,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaStatusDto {
    pub utc_day: String,
    pub req_count: u64,
    pub d1_rows_read: u64,
    pub d1_rows_written: u64,
    pub github_runs: u64,
    pub cloud_run_calls: u64,
    pub vps_jobs: u64,
    pub req_pct: u32,
    pub writes_pct: u32,
    pub reads_pct: u32,
    pub max_pct: u32,
    pub severity: QuotaSeverity,
    pub telemetry_shed: bool,
    pub storefront_cache_ttl_secs: u64,
    pub flushed_batches: u64,
}

#[derive(Clone, Debug, Default)]
struct QuotaTotals {
    req_count: u64,
    d1_rows_read: u64,
    d1_rows_written: u64,
    github_runs: u64,
    cloud_run_calls: u64,
    vps_jobs: u64,
}

impl QuotaTotals {
    fn add_assign(&mut self, other: &Self) {
        self.req_count = self.req_count.saturating_add(other.req_count);
        self.d1_rows_read = self.d1_rows_read.saturating_add(other.d1_rows_read);
        self.d1_rows_written = self.d1_rows_written.saturating_add(other.d1_rows_written);
        self.github_runs = self.github_runs.saturating_add(other.github_runs);
        self.cloud_run_calls = self.cloud_run_calls.saturating_add(other.cloud_run_calls);
        self.vps_jobs = self.vps_jobs.saturating_add(other.vps_jobs);
    }

    fn is_zero(&self) -> bool {
        self.req_count == 0
            && self.d1_rows_read == 0
            && self.d1_rows_written == 0
            && self.github_runs == 0
            && self.cloud_run_calls == 0
            && self.vps_jobs == 0
    }
}

#[derive(Debug)]
struct QuotaAccumulator {
    utc_day: String,
    persisted: QuotaTotals,
    pending: QuotaTotals,
    ops_since_flush: u64,
    flushed_batches: u64,
}

/// Computes `YYYY-MM-DD` in UTC from Unix milliseconds without floats or chrono dependencies.
pub fn utc_day_from_ms(now_ms: i64) -> String {
    let secs = now_ms.div_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

fn pct_of(used: u64, cap: u64) -> u32 {
    if cap == 0 {
        return 100;
    }
    let scaled = (u128::from(used) * 100) / u128::from(cap);
    u32::try_from(scaled.min(10_000)).unwrap_or(10_000)
}

fn non_neg_u64(val: i64) -> u64 {
    if val <= 0 {
        0
    } else {
        u64::try_from(val).unwrap_or(0)
    }
}

fn col_u64(row: &serde_json::Map<String, Value>, col: &str) -> u64 {
    row.get(col)
        .and_then(Value::as_i64)
        .map(non_neg_u64)
        .unwrap_or(0)
}

#[derive(Debug)]
pub struct PlatformQuotaDetector {
    daily_req_cap: u64,
    daily_d1_writes_cap: u64,
    daily_d1_reads_cap: u64,
    warning_pct: u32,
    autoprotect_pct: u32,
    flush_batch_ops: u64,
    base_cache_ttl_secs: u64,
    coalescer: WriteCoalescer,
    state: RefCell<QuotaAccumulator>,
}

impl PlatformQuotaDetector {
    pub fn new(cfg: &OrchestratorConfig) -> Self {
        Self {
            daily_req_cap: cfg.daily_req_cap.max(1),
            daily_d1_writes_cap: cfg.daily_d1_writes_cap.max(1),
            daily_d1_reads_cap: cfg.daily_d1_reads_cap.max(1),
            warning_pct: cfg.warning_quota_pct.min(100),
            autoprotect_pct: cfg.fallback_on_quota_pct.clamp(cfg.warning_quota_pct, 100),
            flush_batch_ops: cfg.quota_flush_batch_ops.max(1),
            base_cache_ttl_secs: cfg.base_storefront_cache_ttl_secs.max(10),
            coalescer: WriteCoalescer::new(cfg.quota_flush_min_interval_ms),
            state: RefCell::new(QuotaAccumulator {
                utc_day: String::new(),
                persisted: QuotaTotals::default(),
                pending: QuotaTotals::default(),
                ops_since_flush: 0,
                flushed_batches: 0,
            }),
        }
    }

    /// Seeds the internal `WriteCoalescer` window timestamp cleanly at isolate boot.
    pub fn seed_coalescer_clock(&self, bucket_key: &str, now_ms: i64) {
        let _ = self.coalescer.should_flush(bucket_key, now_ms);
    }

    fn sync_utc_day(state: &mut QuotaAccumulator, now_ms: i64) {
        let today = utc_day_from_ms(now_ms);
        if state.utc_day != today {
            state.utc_day = today;
            state.persisted = QuotaTotals::default();
            state.pending = QuotaTotals::default();
            state.ops_since_flush = 0;
            state.flushed_batches = 0;
        }
    }

    pub fn evaluate_status(&self, now_ms: i64) -> QuotaStatusDto {
        let mut guard = self.state.borrow_mut();
        Self::sync_utc_day(&mut guard, now_ms);
        self.build_status_from_acc(&guard)
    }

    pub async fn load_day(
        &self,
        store: &dyn SqlStore,
        bucket_key: &str,
        now_ms: i64,
    ) -> Result<QuotaStatusDto, EngineError> {
        let today = utc_day_from_ms(now_ms);
        let row_opt = store
            .query_one_opt(
                "SELECT utc_day, req_count, d1_rows_read, d1_rows_written, github_runs, cloud_run_calls, vps_jobs \
                 FROM runtime_quota_counters WHERE bucket_key = ?",
                vec![bucket_key.into()],
            )
            .await?;

        let mut guard = self.state.borrow_mut();
        Self::sync_utc_day(&mut guard, now_ms);
        if let Some(row) = row_opt
            && row.get("utc_day").and_then(Value::as_str) == Some(today.as_str())
        {
            guard.persisted = QuotaTotals {
                req_count: col_u64(&row, "req_count"),
                d1_rows_read: col_u64(&row, "d1_rows_read"),
                d1_rows_written: col_u64(&row, "d1_rows_written"),
                github_runs: col_u64(&row, "github_runs"),
                cloud_run_calls: col_u64(&row, "cloud_run_calls"),
                vps_jobs: col_u64(&row, "vps_jobs"),
            };
        }
        Ok(self.build_status_from_acc(&guard))
    }

    pub async fn record_observation(
        &self,
        store: &dyn SqlStore,
        bucket_key: &str,
        req_delta: u64,
        stats: Option<SqlStoreStats>,
        now_ms: i64,
    ) -> Result<QuotaStatusDto, EngineError> {
        let should_flush = {
            let mut guard = self.state.borrow_mut();
            Self::sync_utc_day(&mut guard, now_ms);
            guard.pending.req_count = guard.pending.req_count.saturating_add(req_delta);
            if let Some(st) = stats {
                let r = st.last_rows_read.map(non_neg_u64).unwrap_or(0);
                let w = st.last_rows_written.map(non_neg_u64).unwrap_or(0);
                guard.pending.d1_rows_read = guard.pending.d1_rows_read.saturating_add(r);
                guard.pending.d1_rows_written = guard.pending.d1_rows_written.saturating_add(w);
            }
            guard.ops_since_flush = guard.ops_since_flush.saturating_add(1);
            guard.ops_since_flush >= self.flush_batch_ops
                || (guard.ops_since_flush > 0 && self.coalescer.should_flush(bucket_key, now_ms))
        };

        if should_flush {
            return self.flush_now(store, bucket_key, now_ms).await;
        }
        Ok(self.evaluate_status(now_ms))
    }

    pub async fn record_heavy_dispatch(
        &self,
        store: &dyn SqlStore,
        bucket_key: &str,
        mode: HeavyJobMode,
        now_ms: i64,
    ) -> Result<QuotaStatusDto, EngineError> {
        {
            let mut guard = self.state.borrow_mut();
            Self::sync_utc_day(&mut guard, now_ms);
            match mode {
                HeavyJobMode::GitHubActions => {
                    guard.pending.github_runs = guard.pending.github_runs.saturating_add(1);
                }
                HeavyJobMode::CloudRunHttp => {
                    guard.pending.cloud_run_calls = guard.pending.cloud_run_calls.saturating_add(1);
                }
                HeavyJobMode::NativeVps | HeavyJobMode::Mock => {
                    guard.pending.vps_jobs = guard.pending.vps_jobs.saturating_add(1);
                }
            }
        }
        self.flush_now(store, bucket_key, now_ms).await
    }

    pub async fn flush_now(
        &self,
        store: &dyn SqlStore,
        bucket_key: &str,
        now_ms: i64,
    ) -> Result<QuotaStatusDto, EngineError> {
        let (utc_day, delta) = {
            let mut guard = self.state.borrow_mut();
            Self::sync_utc_day(&mut guard, now_ms);
            if guard.pending.is_zero() {
                return Ok(self.build_status_from_acc(&guard));
            }
            let d = guard.pending.clone();
            (guard.utc_day.clone(), d)
        };

        let stmt = storeos_kernel::db::SqlStmt::new(
            "INSERT INTO runtime_quota_counters (
                bucket_key, utc_day, req_count, d1_rows_read, d1_rows_written,
                github_runs, cloud_run_calls, vps_jobs, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(bucket_key) DO UPDATE SET
                utc_day = excluded.utc_day,
                req_count = CASE WHEN runtime_quota_counters.utc_day = excluded.utc_day THEN runtime_quota_counters.req_count + excluded.req_count ELSE excluded.req_count END,
                d1_rows_read = CASE WHEN runtime_quota_counters.utc_day = excluded.utc_day THEN runtime_quota_counters.d1_rows_read + excluded.d1_rows_read ELSE excluded.d1_rows_read END,
                d1_rows_written = CASE WHEN runtime_quota_counters.utc_day = excluded.utc_day THEN runtime_quota_counters.d1_rows_written + excluded.d1_rows_written ELSE excluded.d1_rows_written END,
                github_runs = CASE WHEN runtime_quota_counters.utc_day = excluded.utc_day THEN runtime_quota_counters.github_runs + excluded.github_runs ELSE excluded.github_runs END,
                cloud_run_calls = CASE WHEN runtime_quota_counters.utc_day = excluded.utc_day THEN runtime_quota_counters.cloud_run_calls + excluded.cloud_run_calls ELSE excluded.cloud_run_calls END,
                vps_jobs = CASE WHEN runtime_quota_counters.utc_day = excluded.utc_day THEN runtime_quota_counters.vps_jobs + excluded.vps_jobs ELSE excluded.vps_jobs END,
                updated_at_ms = excluded.updated_at_ms",
            vec![
                bucket_key.into(),
                utc_day.into(),
                i64::try_from(delta.req_count).unwrap_or(i64::MAX).into(),
                i64::try_from(delta.d1_rows_read).unwrap_or(i64::MAX).into(),
                i64::try_from(delta.d1_rows_written).unwrap_or(i64::MAX).into(),
                i64::try_from(delta.github_runs).unwrap_or(i64::MAX).into(),
                i64::try_from(delta.cloud_run_calls).unwrap_or(i64::MAX).into(),
                i64::try_from(delta.vps_jobs).unwrap_or(i64::MAX).into(),
                now_ms.into(),
            ],
        );
        store.exec_batch_atomic(vec![stmt]).await?;
        let _ = store.take_last_stats();

        let mut guard = self.state.borrow_mut();
        guard.persisted.add_assign(&delta);
        guard.pending = QuotaTotals::default();
        guard.ops_since_flush = 0;
        guard.flushed_batches = guard.flushed_batches.saturating_add(1);
        Ok(self.build_status_from_acc(&guard))
    }

    fn build_status_from_acc(&self, acc: &QuotaAccumulator) -> QuotaStatusDto {
        let mut combined = acc.persisted.clone();
        combined.add_assign(&acc.pending);
        let req_pct = pct_of(combined.req_count, self.daily_req_cap);
        let writes_pct = pct_of(combined.d1_rows_written, self.daily_d1_writes_cap);
        let reads_pct = pct_of(combined.d1_rows_read, self.daily_d1_reads_cap);
        let max_pct = req_pct.max(writes_pct).max(reads_pct);

        let severity = if max_pct >= self.autoprotect_pct {
            QuotaSeverity::AutoProtect85
        } else if max_pct >= self.warning_pct {
            QuotaSeverity::Warning75
        } else {
            QuotaSeverity::Healthy
        };

        let (telemetry_shed, ttl_mult) = match severity {
            QuotaSeverity::Healthy => (false, 1_u64),
            QuotaSeverity::Warning75 => (false, 2_u64),
            QuotaSeverity::AutoProtect85 => (true, 4_u64),
        };

        QuotaStatusDto {
            utc_day: acc.utc_day.clone(),
            req_count: combined.req_count,
            d1_rows_read: combined.d1_rows_read,
            d1_rows_written: combined.d1_rows_written,
            github_runs: combined.github_runs,
            cloud_run_calls: combined.cloud_run_calls,
            vps_jobs: combined.vps_jobs,
            req_pct,
            writes_pct,
            reads_pct,
            max_pct,
            severity,
            telemetry_shed,
            storefront_cache_ttl_secs: self.base_cache_ttl_secs.saturating_mul(ttl_mult),
            flushed_batches: acc.flushed_batches,
        }
    }
}
