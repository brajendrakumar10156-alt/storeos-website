//! Smoke test for Cargo feature profiles and verified Cloudflare platform limits.

use crate::features::{
    active_runtime_profile, CF_FREE_CPU_MS_CAP, CF_FREE_CRON_TRIGGERS_CAP,
    CF_FREE_D1_DAILY_READS_CAP, CF_FREE_D1_DAILY_WRITES_CAP, CF_FREE_D1_DB_SIZE_BYTES,
    CF_FREE_SUBREQUESTS_PER_REQ_CAP, CF_KV_MAX_VALUE_BYTES, CF_PAID_CRON_TRIGGERS_CAP,
    CF_PAID_D1_DB_SIZE_BYTES, CF_PAID_DEFAULT_SUBREQUESTS_PER_REQ_CAP, CF_PAID_MAX_CPU_MS_CAP,
    CF_QUEUES_MAX_MESSAGE_BYTES, CF_WORKER_COLD_START_TARGET_BYTES, CF_WORKER_ISOLATE_MEMORY_MB,
    CF_WORKER_STARTUP_TIMEOUT_MS, CF_WORKER_UNCOMPRESSED_LIMIT_BYTES,
};

#[test]
fn orchestrator_feature_profile_and_free_tier_budgets_match_spec() {
    let profile = active_runtime_profile();
    assert!(profile.commerce_surface || profile.billing_ops_surface);
    assert_eq!(profile.commerce_surface, cfg!(feature = "surface-commerce"));
    assert_eq!(profile.billing_ops_surface, cfg!(feature = "surface-billing-ops"));
    assert_eq!(profile.native_runtime, cfg!(feature = "runtime-native"));
    assert_eq!(profile.cloudflare_runtime, cfg!(feature = "runtime-cloudflare"));
    assert_eq!(CF_WORKER_UNCOMPRESSED_LIMIT_BYTES, 67_108_864);
    assert_eq!(CF_WORKER_COLD_START_TARGET_BYTES, 12_582_912);
    assert_eq!(CF_WORKER_STARTUP_TIMEOUT_MS, 1_000);
    assert_eq!(CF_WORKER_ISOLATE_MEMORY_MB, 128);
    assert_eq!(CF_FREE_CPU_MS_CAP, 10);
    assert_eq!(CF_PAID_MAX_CPU_MS_CAP, 300_000);
    assert_eq!(CF_FREE_SUBREQUESTS_PER_REQ_CAP, 50);
    assert_eq!(CF_PAID_DEFAULT_SUBREQUESTS_PER_REQ_CAP, 10_000);
    assert_eq!(CF_FREE_CRON_TRIGGERS_CAP, 5);
    assert_eq!(CF_PAID_CRON_TRIGGERS_CAP, 1_000);
    assert_eq!(CF_FREE_D1_DAILY_WRITES_CAP, 100_000);
    assert_eq!(CF_FREE_D1_DAILY_READS_CAP, 5_000_000);
    assert_eq!(CF_FREE_D1_DB_SIZE_BYTES, 500_000_000);
    assert_eq!(CF_PAID_D1_DB_SIZE_BYTES, 10_000_000_000);
    assert_eq!(CF_KV_MAX_VALUE_BYTES, 26_214_400);
    assert_eq!(CF_QUEUES_MAX_MESSAGE_BYTES, 131_072);
}
