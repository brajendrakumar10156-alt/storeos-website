//! Cargo feature profile introspection and Cloudflare Workers Free Tier budget invariants.

use serde::{Deserialize, Serialize};

/// Hard Cloudflare Workers Free Tier compressed WASM script ceiling (`3 MiB` = `3_145_728` bytes).
pub const CF_FREE_WASM_GZIP_BUDGET_BYTES: usize = 3 * 1024 * 1024;
/// Hard Cloudflare Workers Free Tier CPU limit per HTTP request (`10 ms`).
pub const CF_FREE_CPU_MS_CAP: u64 = 10;
/// Cloudflare D1 Free Tier hard daily write ceiling (`100_000` rows/day UTC).
pub const CF_FREE_D1_DAILY_WRITES_CAP: u64 = 100_000;
/// Cloudflare D1 Free Tier hard daily read ceiling (`5_000_000` rows/day UTC).
pub const CF_FREE_D1_DAILY_READS_CAP: u64 = 5_000_000;
/// Cloudflare Workers Free Tier daily HTTP request ceiling (`100_000` req/day UTC).
pub const CF_FREE_DAILY_REQUESTS_CAP: u64 = 100_000;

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
