//! Cargo feature profile introspection and verified Cloudflare platform limits (`Workers`, `D1`, `Queues`, `KV`).

use serde::{Deserialize, Serialize};

/// Cloudflare Workers uncompressed bundle limit (`Total Upload`) for BOTH Free & Paid plans
/// (`64 MiB` = `67_108_864` bytes; Cloudflare removed legacy `3 MB` / `10 MB` compressed caps).
pub const CF_WORKER_UNCOMPRESSED_LIMIT_BYTES: usize = 64 * 1024 * 1024;
/// Recommended compact WASM target (`12 MiB` uncompressed keeps startup `<< 1s` & RAM `<< 128 MB`).
pub const CF_WORKER_COLD_START_TARGET_BYTES: usize = 12 * 1024 * 1024;
/// Cloudflare Workers startup / global-scope initialization time limit (`1_000 ms` = `1 s`).
pub const CF_WORKER_STARTUP_TIMEOUT_MS: u64 = 1_000;
/// Cloudflare Workers isolate runtime RAM ceiling across Free, Paid, & Enterprise (`128 MB`).
pub const CF_WORKER_ISOLATE_MEMORY_MB: usize = 128;

/// Hard Cloudflare Workers Free Tier CPU limit per HTTP request / Cron trigger (`10 ms`).
pub const CF_FREE_CPU_MS_CAP: u64 = 10;
/// Cloudflare Workers Paid default HTTP CPU limit (`30_000 ms` = `30 s`).
pub const CF_PAID_DEFAULT_CPU_MS_CAP: u64 = 30_000;
/// Cloudflare Workers Paid configurable maximum HTTP / Durable Object CPU limit (`300_000 ms` = `5 min`).
pub const CF_PAID_MAX_CPU_MS_CAP: u64 = 300_000;

/// Cloudflare Workers Free Tier external subrequest limit per invocation (`50`).
pub const CF_FREE_SUBREQUESTS_PER_REQ_CAP: u32 = 50;
/// Cloudflare Workers Paid default subrequest limit per invocation (`10_000`, configurable higher).
pub const CF_PAID_DEFAULT_SUBREQUESTS_PER_REQ_CAP: u32 = 10_000;

/// Cloudflare Workers Cron Triggers per account (`5` on Free, `1_000` on Paid).
pub const CF_FREE_CRON_TRIGGERS_CAP: u32 = 5;
/// Cloudflare Workers Paid Cron Triggers per account (`1_000`).
pub const CF_PAID_CRON_TRIGGERS_CAP: u32 = 1_000;

/// Cloudflare Workers Free Tier daily HTTP request ceiling (`100_000` req/day UTC).
pub const CF_FREE_DAILY_REQUESTS_CAP: u64 = 100_000;
/// Cloudflare D1 Free Tier hard daily write ceiling (`100_000` rows/day UTC).
pub const CF_FREE_D1_DAILY_WRITES_CAP: u64 = 100_000;
/// Cloudflare D1 Free Tier hard daily read ceiling (`5_000_000` rows/day UTC).
pub const CF_FREE_D1_DAILY_READS_CAP: u64 = 5_000_000;
/// Cloudflare D1 Free Tier maximum single database size (`500 MB`; `10` DBs, `5 GB` total).
pub const CF_FREE_D1_DB_SIZE_BYTES: u64 = 500_000_000;
/// Cloudflare D1 Paid Tier maximum single database size (`10 GB`; `100k` DBs included, `1 TB` total).
pub const CF_PAID_D1_DB_SIZE_BYTES: u64 = 10_000_000_000;
/// Cloudflare D1 SQL queries per Worker invocation (`50` Free / `1_000` Paid; `30s` query timeout).
pub const CF_FREE_D1_QUERIES_PER_REQ_CAP: u32 = 50;
/// Cloudflare D1 Paid SQL queries per Worker invocation (`1_000`).
pub const CF_PAID_D1_QUERIES_PER_REQ_CAP: u32 = 1_000;

/// Cloudflare Workers KV maximum single value size (`25 MiB` = `26_214_400` bytes; `1_000` namespaces).
pub const CF_KV_MAX_VALUE_BYTES: usize = 25 * 1024 * 1024;
/// Cloudflare Queues maximum single message payload (`128 KB` = `131_072` bytes).
pub const CF_QUEUES_MAX_MESSAGE_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeFeatureProfile {
    pub commerce_surface: bool,
    pub billing_ops_surface: bool,
    pub cloudflare_runtime: bool,
    pub native_runtime: bool,
    pub exports_enabled: bool,
}

pub const fn active_runtime_profile() -> RuntimeFeatureProfile {
    RuntimeFeatureProfile {
        commerce_surface: cfg!(feature = "surface-commerce"),
        billing_ops_surface: cfg!(feature = "surface-billing-ops"),
        cloudflare_runtime: cfg!(feature = "runtime-cloudflare"),
        native_runtime: cfg!(feature = "runtime-native"),
        exports_enabled: cfg!(feature = "exports"),
    }
}
