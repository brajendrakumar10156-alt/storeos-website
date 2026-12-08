//! Unified `AppState` (`Send + Sync + Clone`) & `LocalEnv` bridging `wasm32` Cloudflare Workers
//! (`D1SqlStore` + `worker::send`) and Native Tokio/SQLite (`SqliteSqlStore` on `LocalPool`)
//! with ZERO `unsafe` code (`#![forbid(unsafe_code)]`).

use crate::adapters::outbox_dispatcher::{FreeTierOutboxDispatcher, MockOutboxDispatcher};
use crate::gateway::edge_guard::AuditLogRecord;
use crate::gateway::idempotency::{
    begin_http_idempotency, compute_request_sha256, execute_with_idempotency, IdemRequestMeta,
    IdemScope,
};
use crate::gateway::rate_limit_breaker::{CircuitBreaker, QuotaBucketRateLimiter};
use crate::runtime::config::OrchestratorConfig;
use crate::runtime::quota_detector::PlatformQuotaDetector;
use crate::runtime::switch_router::{EffectiveRuntimeRoute, SwitchFlipRouter};
use crate::{SqlLockAndIdempotencyStore, SqlTransactionStorage};
use axum::http::StatusCode;
use serde_json::Value;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::gateway::throttle::{NegativeAuthCache, RateLimitDecision, WriteCoalescer};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{EngineError, SecretString};

#[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
use crate::adapters::sqlite_sql_store::SqliteSqlStore;
#[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
use crate::migrations_runner::UnifiedMigrationRunner;

#[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
use crate::adapters::d1_sql_store::D1SqlStore;

const MAX_AUDIT_RING_LEN: usize = 512;

pub type LocalFuture<'a, R> = Pin<Box<dyn Future<Output = R> + 'a>>;

pub struct LocalEnv {
    #[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
    pub store_db: SqliteSqlStore,
    #[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
    pub billing_db: SqliteSqlStore,
    #[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
    pub mail_db: SqliteSqlStore,

    #[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
    pub store_db: D1SqlStore,
    #[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
    pub billing_db: D1SqlStore,
    #[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
    pub mail_db: D1SqlStore,

    pub quota_detector: PlatformQuotaDetector,
    pub switch_router: SwitchFlipRouter,
    pub outbox_free: FreeTierOutboxDispatcher,
    pub outbox_mock: MockOutboxDispatcher,
    pub event_sink: MemoryEventSink,
    pub config: OrchestratorConfig,
    pub jwt_secret: SecretString,
    pub webhook_secret: SecretString,
    clock_ms: Arc<AtomicI64>,
}

impl LocalEnv {
    pub fn store(&self) -> &dyn SqlStore {
        &self.store_db
    }

    pub fn billing(&self) -> &dyn SqlStore {
        &self.billing_db
    }

    pub fn mail(&self) -> &dyn SqlStore {
        &self.mail_db
    }

    pub fn now_ms(&self) -> i64 {
        self.clock_ms.load(Ordering::SeqCst)
    }

    pub fn locks(&self) -> SqlLockAndIdempotencyStore<'_, impl Fn() -> i64 + '_> {
        let clk = Arc::clone(&self.clock_ms);
        SqlLockAndIdempotencyStore::new(self.store(), move || clk.load(Ordering::SeqCst))
    }

    pub fn tx_storage(&self) -> SqlTransactionStorage<'_, impl Fn() -> i64 + '_> {
        let clk = Arc::clone(&self.clock_ms);
        SqlTransactionStorage::new(self.store(), move || clk.load(Ordering::SeqCst))
    }

    pub async fn effective_route(&self) -> Result<EffectiveRuntimeRoute, EngineError> {
        let now = self.now_ms();
        let sw = self
            .switch_router
            .load_or_init(self.store(), &self.config, now)
            .await?;
        let quota = self.quota_detector.evaluate_status(now);
        Ok(self.switch_router.resolve_effective(&sw, &quota))
    }
}

struct SharedGatewayHandles {
    clock_ms: Arc<AtomicI64>,
    rate_limiter: Mutex<QuotaBucketRateLimiter>,
    circuit_breaker: CircuitBreaker,
    negative_auth_cache: Mutex<NegativeAuthCache>,
    api_key_coalescer: Mutex<WriteCoalescer>,
    audit_logs: Mutex<VecDeque<AuditLogRecord>>,
    jwt_secret: SecretString,
    webhook_secret: SecretString,
}

#[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
type NativeDispatchJob = Box<dyn FnOnce(Rc<LocalEnv>) -> Pin<Box<dyn Future<Output = ()>>> + Send>;

#[derive(Clone)]
pub struct AppState {
    #[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
    sender: tokio::sync::mpsc::UnboundedSender<NativeDispatchJob>,

    #[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
    edge_env: Arc<worker::send::SendWrapper<Rc<LocalEnv>>>,

    shared: Arc<SharedGatewayHandles>,
}

impl AppState {
    fn build_shared(
        now_ms: i64,
        jwt_secret: SecretString,
        webhook_secret: SecretString,
    ) -> Arc<SharedGatewayHandles> {
        Arc::new(SharedGatewayHandles {
            clock_ms: Arc::new(AtomicI64::new(now_ms)),
            rate_limiter: Mutex::new(QuotaBucketRateLimiter::new(120, 20)),
            circuit_breaker: CircuitBreaker::default(),
            negative_auth_cache: Mutex::new(NegativeAuthCache::new(15)),
            api_key_coalescer: Mutex::new(WriteCoalescer::new(60_000)),
            audit_logs: Mutex::new(VecDeque::with_capacity(MAX_AUDIT_RING_LEN)),
            jwt_secret,
            webhook_secret,
        })
    }

    #[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
    pub async fn in_memory_for_test(now_ms: i64) -> Result<Self, EngineError> {
        let jwt_secret = SecretString::new("storeos_test_jwt_secret_key_32bytes_min!");
        let webhook_secret = SecretString::new("storeos_test_webhook_secret_key_32b!");
        Self::with_sqlite_paths(
            ":memory:",
            ":memory:",
            ":memory:",
            now_ms,
            jwt_secret,
            webhook_secret,
        )
        .await
    }

    #[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
    pub async fn with_sqlite_paths(
        store_path: &str,
        billing_path: &str,
        mail_path: &str,
        now_ms: i64,
        jwt_secret: SecretString,
        webhook_secret: SecretString,
    ) -> Result<Self, EngineError> {
        use futures::task::LocalSpawnExt;

        let shared = Self::build_shared(now_ms, jwt_secret.clone(), webhook_secret.clone());
        let shared_clock = Arc::clone(&shared.clock_ms);
        let store_path = store_path.to_string();
        let billing_path = billing_path.to_string();
        let mail_path = mail_path.to_string();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<NativeDispatchJob>();
        let (boot_tx, boot_rx) = tokio::sync::oneshot::channel::<Result<(), EngineError>>();

        std::thread::spawn(move || {
            let open_store = |p: &str| {
                if p == ":memory:" {
                    SqliteSqlStore::in_memory()
                } else {
                    SqliteSqlStore::open_file(std::path::Path::new(p))
                }
            };
            let init_res = (|| -> Result<LocalEnv, EngineError> {
                let store_db = open_store(&store_path)?;
                let billing_db = open_store(&billing_path)?;
                let mail_db = open_store(&mail_path)?;
                let cfg = OrchestratorConfig::for_cf_free();
                let detector = PlatformQuotaDetector::new(&cfg);
                detector.seed_coalescer_clock("global", now_ms);
                Ok(LocalEnv {
                    store_db,
                    billing_db,
                    mail_db,
                    quota_detector: detector,
                    switch_router: SwitchFlipRouter::new(),
                    outbox_free: FreeTierOutboxDispatcher::new(),
                    outbox_mock: MockOutboxDispatcher::default(),
                    event_sink: MemoryEventSink::default(),
                    config: cfg,
                    jwt_secret,
                    webhook_secret,
                    clock_ms: shared_clock,
                })
            })();

            let env = match init_res {
                Ok(e) => {
                    let _ = boot_tx.send(Ok(()));
                    Rc::new(e)
                }
                Err(err) => {
                    let _ = boot_tx.send(Err(err));
                    return;
                }
            };

            let mut pool = futures::executor::LocalPool::new();
            let spawner = pool.spawner();
            pool.run_until(async move {
                while let Some(job) = rx.recv().await {
                    let fut = job(Rc::clone(&env));
                    let _ = spawner.spawn_local(fut);
                }
            });
        });

        boot_rx
            .await
            .map_err(|_| EngineError::Permanent("Local runtime boot channel dropped".to_string()))??;

        let state = Self { sender: tx, shared };
        state
            .try_run_local(move |env| {
                Box::pin(async move {
                    UnifiedMigrationRunner::ensure_store_migrated(env.store(), now_ms).await?;
                    UnifiedMigrationRunner::ensure_billing_migrated(env.billing(), now_ms).await?;
                    #[cfg(feature = "surface-billing-ops")]
                    UnifiedMigrationRunner::ensure_mail_migrated(env.mail(), now_ms).await?;
                    let _ = env
                        .switch_router
                        .load_or_init(env.store(), &env.config, now_ms)
                        .await?;
                    Ok::<(), EngineError>(())
                })
            })
            .await??;

        Ok(state)
    }

    #[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
    pub fn from_cloudflare_d1(
        store_db: D1SqlStore,
        billing_db: D1SqlStore,
        mail_db: D1SqlStore,
        config: OrchestratorConfig,
        jwt_secret: SecretString,
        webhook_secret: SecretString,
        now_ms: i64,
    ) -> Self {
        let shared = Self::build_shared(now_ms, jwt_secret.clone(), webhook_secret.clone());
        let detector = PlatformQuotaDetector::new(&config);
        detector.seed_coalescer_clock("global", now_ms);
        let env = Rc::new(LocalEnv {
            store_db,
            billing_db,
            mail_db,
            quota_detector: detector,
            switch_router: SwitchFlipRouter::new(),
            outbox_free: FreeTierOutboxDispatcher::new(),
            outbox_mock: MockOutboxDispatcher::default(),
            event_sink: MemoryEventSink::default(),
            config,
            jwt_secret,
            webhook_secret,
            clock_ms: Arc::clone(&shared.clock_ms),
        });
        Self {
            edge_env: Arc::new(worker::send::SendWrapper::new(env)),
            shared,
        }
    }

    pub fn now_ms(&self) -> i64 {
        self.shared.clock_ms.load(Ordering::SeqCst)
    }

    pub fn set_clock_ms(&self, now_ms: i64) {
        self.shared.clock_ms.store(now_ms, Ordering::SeqCst);
    }

    pub fn jwt_secret(&self) -> &SecretString {
        &self.shared.jwt_secret
    }

    pub fn webhook_secret(&self) -> &SecretString {
        &self.shared.webhook_secret
    }

    pub fn circuit_breaker(&self) -> &CircuitBreaker {
        &self.shared.circuit_breaker
    }

    pub fn configure_rate_limiter(&self, capacity: u32, leak_per_sec: u32) {
        let mut guard = match self.shared.rate_limiter.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *guard = QuotaBucketRateLimiter::new(capacity, leak_per_sec);
    }

    pub fn check_rate_limit(&self, key: &str, cost: u32, now_ms: u64) -> RateLimitDecision {
        let guard = match self.shared.rate_limiter.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.try_acquire_bucket(key, cost, now_ms)
    }

    pub fn is_negative_auth_cached(&self, raw_token: &str, now_secs: u64) -> bool {
        let digest = sha256_hex(raw_token.as_bytes());
        let guard = match self.shared.negative_auth_cache.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.is_cached_miss(&digest, now_secs)
    }

    pub fn record_negative_auth(&self, raw_token: &str, now_secs: u64) {
        let digest = sha256_hex(raw_token.as_bytes());
        let guard = match self.shared.negative_auth_cache.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.record_miss(&digest, now_secs);
    }

    pub fn should_touch_api_key_last_used(&self, key_id: &str, now_ms: i64) -> bool {
        let guard = match self.shared.api_key_coalescer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.should_flush(key_id, now_ms)
    }

    pub fn record_audit_log(&self, entry: AuditLogRecord) {
        let mut guard = match self.shared.audit_logs.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.len() >= MAX_AUDIT_RING_LEN {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    pub fn recent_audit_logs(&self) -> Vec<AuditLogRecord> {
        let guard = match self.shared.audit_logs.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.iter().cloned().collect()
    }

    /// Executes any `!Send` `BoxLocal` domain-module async workflow cleanly inside the platform runtime.
    pub async fn try_run_local<R, F>(&self, job: F) -> Result<R, EngineError>
    where
        R: Send + 'static,
        F: FnOnce(Rc<LocalEnv>) -> Pin<Box<dyn Future<Output = R>>> + Send + 'static,
    {
        #[cfg(all(feature = "runtime-native", not(target_arch = "wasm32")))]
        {
            let (tx, rx) = tokio::sync::oneshot::channel::<R>();
            let wrapped: NativeDispatchJob = Box::new(move |env| {
                Box::pin(async move {
                    let out = job(env).await;
                    let _ = tx.send(out);
                })
            });
            self.sender
                .send(wrapped)
                .map_err(|_| EngineError::Transient("Local executor channel closed".to_string()))?;
            rx.await
                .map_err(|_| EngineError::Transient("Local executor response dropped".to_string()))
        }
        #[cfg(all(feature = "runtime-cloudflare", target_arch = "wasm32"))]
        {
            let env = Rc::clone(&self.edge_env.0);
            Ok(worker::send::SendFuture::new(job(env)).await)
        }
    }

    pub async fn with_idempotency<F>(
        &self,
        shop_id: &str,
        idem_key_opt: Option<&str>,
        meta: &IdemRequestMeta,
        handler: F,
    ) -> Result<(StatusCode, Value, bool), EngineError>
    where
        F: FnOnce() -> Pin<Box<dyn Future<Output = Result<(StatusCode, Value), EngineError>> + Send>>
            + Send
            + 'static,
    {
        execute_with_idempotency(self, shop_id, idem_key_opt, meta, handler).await
    }

    pub async fn seed_in_progress_idempotency(
        &self,
        shop_id: &str,
        idem_key: &str,
        meta: &IdemRequestMeta,
    ) -> Result<(), EngineError> {
        let req_hash = compute_request_sha256(meta);
        let scope = IdemScope {
            shop_id: shop_id.to_string(),
            idem_key: idem_key.to_string(),
            method: meta.method.clone(),
            path: meta.path.clone(),
        };
        self.try_run_local(move |env| {
            Box::pin(async move {
                let now = env.now_ms();
                let _ = begin_http_idempotency(env.store(), &scope, &req_hash, 600, now).await?;
                Ok::<(), EngineError>(())
            })
        })
        .await?
    }
}
