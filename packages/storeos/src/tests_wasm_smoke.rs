//! Smoke test for Cargo feature profiles and CF Free Tier WASM budget constants.

use crate::features::{
    active_runtime_profile, CF_FREE_CPU_MS_CAP, CF_FREE_D1_DAILY_WRITES_CAP,
    CF_FREE_WASM_GZIP_BUDGET_BYTES,
};

#[test]
fn orchestrator_feature_profile_and_free_tier_budgets_match_spec() {
    let profile = active_runtime_profile();
    assert!(profile.commerce_surface);
    assert!(profile.billing_ops_surface);
    assert!(profile.native_runtime);
    assert!(!profile.cloudflare_runtime);
    assert_eq!(CF_FREE_WASM_GZIP_BUDGET_BYTES, 3_145_728);
    assert_eq!(CF_FREE_CPU_MS_CAP, 10);
    assert_eq!(CF_FREE_D1_DAILY_WRITES_CAP, 100_000);
}
