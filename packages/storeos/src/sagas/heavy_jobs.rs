//! Tri-Mode Sanitized HeavyJobRunner Saga (`GitHubActions` -> `CloudRun` -> `SelfHostedVps`)
//! + Strict Credential/Secret Leak Guard (`SECRET_IN_HEAVY_JOB_PARAMS`).

use crate::runtime::config::HeavyJobMode;
use crate::state::LocalEnv;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{BoxLocal, EngineError, ShopId, UlidId};

/// Recursively inspects JSON parameters and rejects raw credentials, tokens, or passwords
/// so sensitive secrets never touch GitHub Actions workflow inputs, Cloud Run, or D1 `heavy_jobs`.
pub fn contains_secret_key(v: &Value) -> bool {
    match v {
        Value::Object(map) => map.iter().any(|(k, child)| {
            let lk = k.to_ascii_lowercase();
            lk.contains("password")
                || lk.contains("secret")
                || lk.contains("token")
                || lk.contains("api_key")
                || lk.contains("private_key")
                || contains_secret_key(child)
        }),
        Value::Array(arr) => arr.iter().any(contains_secret_key),
        _ => false,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnqueueHeavyJobInput {
    pub shop_id: ShopId,
    pub job_kind: String,
    pub requested_by: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub object_keys: Vec<String>,
    pub callback_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchedHeavyJobDto {
    pub job_id: String,
    pub shop_id: ShopId,
    pub job_kind: String,
    pub dispatch_mode: HeavyJobMode,
    pub job_state: String,
    pub params_sha256: String,
    pub dispatch_ref: String,
}

pub trait HeavyJobRunner {
    fn mode_kind(&self) -> HeavyJobMode;

    fn dispatch<'a>(
        &'a self,
        job_id: &'a str,
        mode: HeavyJobMode,
        input: &'a EnqueueHeavyJobInput,
        params_sha256: &'a str,
    ) -> BoxLocal<'a, String>;
}

#[derive(Clone, Debug)]
pub struct GitHubActionsRunner {
    pub repo_slug: String,
    pub workflow_file: String,
    pub api_base_url: String,
}

impl GitHubActionsRunner {
    pub fn try_new(
        repo_slug: impl Into<String>,
        workflow_file: impl Into<String>,
        api_base_url: impl Into<String>,
    ) -> Result<Self, EngineError> {
        let base = validate_public_https_url(&api_base_url.into())?;
        Ok(Self {
            repo_slug: repo_slug.into(),
            workflow_file: workflow_file.into(),
            api_base_url: base,
        })
    }
}

impl HeavyJobRunner for GitHubActionsRunner {
    fn mode_kind(&self) -> HeavyJobMode {
        HeavyJobMode::GitHubActions
    }

    fn dispatch<'a>(
        &'a self,
        job_id: &'a str,
        _mode: HeavyJobMode,
        input: &'a EnqueueHeavyJobInput,
        params_sha256: &'a str,
    ) -> BoxLocal<'a, String> {
        Box::pin(async move {
            Ok(format!(
                "{}/repos/{}/actions/workflows/{}/dispatches?job_id={}&kind={}&sha={}",
                self.api_base_url.trim_end_matches('/'),
                self.repo_slug.trim(),
                self.workflow_file.trim(),
                job_id,
                input.job_kind.trim(),
                params_sha256
            ))
        })
    }
}

#[derive(Clone, Debug)]
pub struct CloudRunHttpRunner {
    pub endpoint_url: String,
}

impl CloudRunHttpRunner {
    pub fn try_new(endpoint_url: impl Into<String>) -> Result<Self, EngineError> {
        let endpoint = validate_public_https_url(&endpoint_url.into())?;
        Ok(Self {
            endpoint_url: endpoint,
        })
    }
}

impl HeavyJobRunner for CloudRunHttpRunner {
    fn mode_kind(&self) -> HeavyJobMode {
        HeavyJobMode::CloudRunHttp
    }

    fn dispatch<'a>(
        &'a self,
        job_id: &'a str,
        _mode: HeavyJobMode,
        input: &'a EnqueueHeavyJobInput,
        params_sha256: &'a str,
    ) -> BoxLocal<'a, String> {
        Box::pin(async move {
            Ok(format!(
                "{}?job_id={}&kind={}&sha={}",
                self.endpoint_url.trim_end_matches('/'),
                job_id,
                input.job_kind.trim(),
                params_sha256
            ))
        })
    }
}

#[derive(Clone, Debug)]
pub struct NativeVpsRunner {
    pub queue_dir: String,
}

impl NativeVpsRunner {
    pub fn new(queue_dir: impl Into<String>) -> Self {
        Self {
            queue_dir: queue_dir.into(),
        }
    }
}

impl HeavyJobRunner for NativeVpsRunner {
    fn mode_kind(&self) -> HeavyJobMode {
        HeavyJobMode::NativeVps
    }

    fn dispatch<'a>(
        &'a self,
        job_id: &'a str,
        _mode: HeavyJobMode,
        input: &'a EnqueueHeavyJobInput,
        _params_sha256: &'a str,
    ) -> BoxLocal<'a, String> {
        Box::pin(async move {
            Ok(format!(
                "vps-local://{}/{}/{}",
                self.queue_dir.trim_end_matches('/'),
                input.job_kind.trim(),
                job_id
            ))
        })
    }
}

#[derive(Clone, Default)]
pub struct MockHeavyRunner {
    count: Arc<AtomicUsize>,
    last_mode: Arc<Mutex<Option<HeavyJobMode>>>,
}

impl MockHeavyRunner {
    pub fn recorded_count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    pub fn last_mode(&self) -> Option<HeavyJobMode> {
        self.last_mode.lock().ok().and_then(|g| *g)
    }
}

impl HeavyJobRunner for MockHeavyRunner {
    fn mode_kind(&self) -> HeavyJobMode {
        HeavyJobMode::GitHubActions
    }

    fn dispatch<'a>(
        &'a self,
        job_id: &'a str,
        mode: HeavyJobMode,
        input: &'a EnqueueHeavyJobInput,
        _params_sha256: &'a str,
    ) -> BoxLocal<'a, String> {
        Box::pin(async move {
            self.count.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut guard) = self.last_mode.lock() {
                *guard = Some(mode);
            }
            Ok(format!("mock://{}/{job_id}?kind={}", mode.as_str(), input.job_kind.trim()))
        })
    }
}

/// Validates and records a heavy media/CA export job, dispatches it to the active
/// `SwitchFlipRouter` target (`GitHubActions` -> `CloudRun` -> `SelfHostedVps`), transitions
/// `heavy_jobs.job_state` -> `DISPATCHED`, and increments `PlatformQuotaDetector` counters.
pub async fn dispatch_heavy_job(
    env: &LocalEnv,
    runner: &dyn HeavyJobRunner,
    input: EnqueueHeavyJobInput,
) -> Result<DispatchedHeavyJobDto, EngineError> {
    let clean_kind = input.job_kind.trim();
    if clean_kind.is_empty() || clean_kind.len() > 64 {
        return Err(EngineError::Validation {
            code: "INVALID_HEAVY_JOB_KIND",
            message: "HeavyJob job_kind must be 1..=64 chars".to_string(),
        });
    }
    if contains_secret_key(&input.params) {
        return Err(EngineError::Validation {
            code: "SECRET_IN_HEAVY_JOB_PARAMS",
            message: "HeavyJob params must NEVER contain raw credentials or passwords".to_string(),
        });
    }
    if let Some(ref cb) = input.callback_url {
        let _ = validate_public_https_url(cb)?;
    }
    for key in &input.object_keys {
        if key.contains("..") || key.trim().is_empty() {
            return Err(EngineError::Validation {
                code: "INVALID_OBJECT_KEY",
                message: "HeavyJob object_keys cannot be empty or contain path traversal"
                    .to_string(),
            });
        }
    }

    let digest_input = json!({
        "params": &input.params,
        "object_keys": &input.object_keys,
        "callback_url": &input.callback_url,
    });
    let digest_bytes =
        serde_json::to_vec(&digest_input).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let params_sha = sha256_hex(&digest_bytes);

    let eff = env.effective_route().await?;
    let mode = eff.heavy_job_mode;
    let job_id = format!("hj_{}", UlidId::new());
    let now = env.now_ms();
    let exp = now.saturating_add(86_400_000);

    env.store()
        .exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO heavy_jobs (
                id, shop_id, job_kind, requested_by, params_sha256, dispatch_mode,
                job_state, r2_result_key, error_message, job_version,
                created_at_ms, updated_at_ms, expires_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, 'QUEUED', NULL, NULL, 1, ?, ?, ?)",
            vec![
                job_id.clone().into(),
                (&input.shop_id).into(),
                clean_kind.into(),
                input.requested_by.trim().into(),
                params_sha.clone().into(),
                mode.as_str().into(),
                now.into(),
                now.into(),
                exp.into(),
            ],
        )])
        .await?;

    let dispatch_ref = match runner.dispatch(&job_id, mode, &input, &params_sha).await {
        Ok(r) => r,
        Err(err) => {
            let safe_err: String = err.to_string().chars().take(240).collect();
            let _ = env
                .store()
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE heavy_jobs
                     SET job_state = 'FAILED', error_message = ?, job_version = job_version + 1, updated_at_ms = ?
                     WHERE id = ? AND shop_id = ?",
                    vec![
                        safe_err.into(),
                        now.into(),
                        job_id.clone().into(),
                        (&input.shop_id).into(),
                    ],
                )])
                .await;
            return Err(err);
        }
    };

    env.store()
        .exec_batch_atomic(vec![SqlStmt::new(
            "UPDATE heavy_jobs
             SET job_state = 'DISPATCHED', job_version = job_version + 1, updated_at_ms = ?
             WHERE id = ? AND shop_id = ? AND job_state = 'QUEUED'",
            vec![now.into(), job_id.clone().into(), (&input.shop_id).into()],
        )])
        .await?;

    let _ = env
        .quota_detector
        .record_heavy_dispatch(env.store(), "global", mode, now)
        .await?;

    Ok(DispatchedHeavyJobDto {
        job_id,
        shop_id: input.shop_id,
        job_kind: clean_kind.to_string(),
        dispatch_mode: mode,
        job_state: "DISPATCHED".to_string(),
        params_sha256: params_sha,
        dispatch_ref,
    })
}
