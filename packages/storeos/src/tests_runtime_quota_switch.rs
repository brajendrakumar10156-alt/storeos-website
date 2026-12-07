#![allow(clippy::expect_used)]

use crate::SqliteSqlStore;
use crate::migrations_runner::UnifiedMigrationRunner;
use crate::runtime::config::{HeavyJobMode, OrchestratorConfig, OutboxMode, TierPreset};
use crate::runtime::quota_detector::{PlatformQuotaDetector, QuotaSeverity};
use crate::runtime::switch_router::{SwitchFlipRouter, UpdateRuntimeSwitchInput};
use crate::{
    adapters::outbox_dispatcher::{HybridOutboxCoordinator, MockOutboxDispatcher},
};
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::db::{OutboxEventRecord, SqlStore, SqlStoreStats};
use storeos_kernel::security::auth_tokens::PasswordKdfProfile;
use storeos_kernel::types::{EngineError, OutboxEventId, ShopId};

#[test]
fn switch_flip_router_transitions_cf_free_to_cf_paid_to_vps_without_restart() {
    let now = 1_778_000_000_000_i64;
    let store = SqliteSqlStore::in_memory().expect("sqlite");
    block_on(UnifiedMigrationRunner::ensure_store_migrated(&store, now)).expect("migrate");

    let cfg = OrchestratorConfig::for_cf_free();
    let router = SwitchFlipRouter::new();
    let initial = block_on(router.load_or_init(&store, &cfg, now)).expect("init switch");
    assert_eq!(initial.active_tier, TierPreset::CfFree);
    assert_eq!(initial.outbox_mode, OutboxMode::FreeD1Outbox);
    assert_eq!(initial.heavy_job_mode, HeavyJobMode::GitHubActions);
    assert_eq!(initial.password_kdf, PasswordKdfProfile::Pbkdf2Sha256);
    assert_eq!(initial.switch_version, 1);

    // Flip live to CF Paid ($5) without restart
    let paid = block_on(router.flip_tier(
        &store,
        &cfg,
        UpdateRuntimeSwitchInput {
            active_tier: TierPreset::CfPaid5,
            outbox_mode: None,
            heavy_job_mode: None,
            password_kdf: None,
            fallback_on_quota_pct: None,
            expected_version: Some(1),
        },
        now + 1_000,
    ))
    .expect("flip to paid");
    assert_eq!(paid.active_tier, TierPreset::CfPaid5);
    assert_eq!(paid.outbox_mode, OutboxMode::CfQueue);
    assert_eq!(paid.heavy_job_mode, HeavyJobMode::CloudRunHttp);
    assert_eq!(paid.password_kdf, PasswordKdfProfile::Argon2idEdge);
    assert_eq!(paid.switch_version, 2);

    // Stale OCC version must fail cleanly with Conflict
    let conflict = block_on(router.flip_tier(
        &store,
        &cfg,
        UpdateRuntimeSwitchInput {
            active_tier: TierPreset::SelfHostedVps,
            outbox_mode: None,
            heavy_job_mode: None,
            password_kdf: None,
            fallback_on_quota_pct: None,
            expected_version: Some(1),
        },
        now + 1_500,
    ));
    assert!(matches!(conflict, Err(EngineError::Conflict { .. })));

    // Flip to SelfHostedVps using current version 2
    let vps = block_on(router.flip_tier(
        &store,
        &cfg,
        UpdateRuntimeSwitchInput {
            active_tier: TierPreset::SelfHostedVps,
            outbox_mode: None,
            heavy_job_mode: None,
            password_kdf: None,
            fallback_on_quota_pct: None,
            expected_version: Some(2),
        },
        now + 2_000,
    ))
    .expect("flip to vps");
    assert_eq!(vps.active_tier, TierPreset::SelfHostedVps);
    assert_eq!(vps.outbox_mode, OutboxMode::NativeTokio);
    assert_eq!(vps.heavy_job_mode, HeavyJobMode::NativeVps);
    assert_eq!(vps.password_kdf, PasswordKdfProfile::Argon2idStandard);
    assert_eq!(vps.switch_version, 3);

    // Flip to AutoHybrid and test quota-driven failover
    let hybrid = block_on(router.flip_tier(
        &store,
        &cfg,
        UpdateRuntimeSwitchInput {
            active_tier: TierPreset::AutoHybrid,
            outbox_mode: None,
            heavy_job_mode: None,
            password_kdf: None,
            fallback_on_quota_pct: Some(85),
            expected_version: Some(3),
        },
        now + 3_000,
    ))
    .expect("flip to auto_hybrid");

    let detector = PlatformQuotaDetector::new(&cfg);
    let healthy = detector.evaluate_status(now + 3_000);
    let eff_healthy = router.resolve_effective(&hybrid, &healthy);
    assert_eq!(eff_healthy.heavy_job_mode, HeavyJobMode::GitHubActions);
    assert!(!eff_healthy.telemetry_shed);
    assert!(eff_healthy.checkout_orders_allowed);
}

#[test]
fn quota_detector_triggers_75pct_warning_and_85pct_telemetry_shed_and_failover() {
    let now = 1_778_000_000_000_i64;
    let store = SqliteSqlStore::in_memory().expect("sqlite");
    block_on(UnifiedMigrationRunner::ensure_store_migrated(&store, now)).expect("migrate");

    let mut cfg = OrchestratorConfig::for_cf_free();
    cfg.daily_req_cap = 1_000;
    cfg.daily_d1_writes_cap = 1_000;
    cfg.quota_flush_batch_ops = 50;
    cfg.quota_flush_min_interval_ms = 120_000;

    let detector = PlatformQuotaDetector::new(&cfg);
    detector.seed_coalescer_clock("global", now);

    // 49 requests with 10 D1 writes each => 0 DB flushes inside coalescer batch window
    for i in 0..49_i64 {
        let stats = SqlStoreStats {
            last_size_after_bytes: None,
            last_rows_read: Some(20),
            last_rows_written: Some(10),
        };
        let status = block_on(detector.record_observation(&store, "global", 1, Some(stats), now + i * 100))
            .expect("record 49");
        assert_eq!(status.flushed_batches, 0);
        assert_eq!(status.severity, QuotaSeverity::Healthy);
    }

    // 50th request hits batch threshold => exactly 1 D1 upsert
    let st_50 = block_on(detector.record_observation(
        &store,
        "global",
        1,
        Some(SqlStoreStats {
            last_size_after_bytes: None,
            last_rows_read: Some(20),
            last_rows_written: Some(10),
        }),
        now + 5_000,
    ))
    .expect("record 50");
    assert_eq!(st_50.flushed_batches, 1);
    assert_eq!(st_50.d1_rows_written, 500);
    assert_eq!(st_50.writes_pct, 50);

    // 25 more ops => 750 writes (75% warning + storefront TTL boost)
    let mut st_75 = st_50.clone();
    for i in 50..75_i64 {
        st_75 = block_on(detector.record_observation(
            &store,
            "global",
            1,
            Some(SqlStoreStats {
                last_size_after_bytes: None,
                last_rows_read: Some(20),
                last_rows_written: Some(10),
            }),
            now + i * 100,
        ))
        .expect("record 75");
    }
    assert_eq!(st_75.d1_rows_written, 750);
    assert_eq!(st_75.severity, QuotaSeverity::Warning75);
    assert!(!st_75.telemetry_shed);
    assert!(st_75.storefront_cache_ttl_secs >= 120);

    // 25 more ops => 100 ops total -> 1000 writes, check crossing 85% along the way
    let mut st_85 = st_75.clone();
    for i in 75..85_i64 {
        st_85 = block_on(detector.record_observation(
            &store,
            "global",
            1,
            Some(SqlStoreStats {
                last_size_after_bytes: None,
                last_rows_read: Some(20),
                last_rows_written: Some(10),
            }),
            now + i * 100,
        ))
        .expect("record 85");
    }
    assert_eq!(st_85.severity, QuotaSeverity::AutoProtect85);
    assert!(st_85.telemetry_shed);
    assert_eq!(st_85.flushed_batches, 1, "still only 1 DB write until op #100");

    // Verify AutoHybrid switches heavy jobs to CloudRunHttp while Checkout stays allowed
    let router = SwitchFlipRouter::new();
    let switch_row = block_on(router.flip_tier(
        &store,
        &cfg,
        UpdateRuntimeSwitchInput {
            active_tier: TierPreset::AutoHybrid,
            outbox_mode: None,
            heavy_job_mode: None,
            password_kdf: None,
            fallback_on_quota_pct: Some(85),
            expected_version: None,
        },
        now + 9_000,
    ))
    .expect("hybrid switch");
    let effective = router.resolve_effective(&switch_row, &st_85);
    assert_eq!(effective.heavy_job_mode, HeavyJobMode::CloudRunHttp);
    assert!(effective.telemetry_shed);
    assert!(effective.checkout_orders_allowed);
    assert_eq!(effective.storefront_cache_ttl_multiplier, 4);

    // Finish to 100th op => flushed_batches == 2 across 100 ops (2% write overhead!)
    let mut st_100 = st_85;
    for i in 85..100_i64 {
        st_100 = block_on(detector.record_observation(
            &store,
            "global",
            1,
            Some(SqlStoreStats {
                last_size_after_bytes: None,
                last_rows_read: Some(20),
                last_rows_written: Some(10),
            }),
            now + i * 100,
        ))
        .expect("record 100");
    }
    assert_eq!(st_100.flushed_batches, 2);

    // Next UTC day resets counters cleanly
    let next_day = block_on(detector.record_observation(&store, "global", 1, None, now + 86_400_000))
        .expect("next utc day");
    assert_eq!(next_day.req_count, 1);
    assert_eq!(next_day.d1_rows_written, 0);
    assert_eq!(next_day.severity, QuotaSeverity::Healthy);
}

#[test]
fn outbox_dispatcher_batches_pending_records_retries_with_backoff_and_switches_to_queue_mode() {
    let now = 1_778_000_000_000_i64;
    let store = SqliteSqlStore::in_memory().expect("sqlite");
    block_on(UnifiedMigrationRunner::ensure_store_migrated(&store, now)).expect("migrate");

    let shop = ShopId::new();
    let rec_ok_1 = OutboxEventRecord::try_new(
        OutboxEventId::new(),
        shop.clone(),
        "order.placed",
        &json!({"order_id": "ord_1"}),
        Some("grp_1".into()),
        now,
    )
    .expect("rec 1");
    let rec_ok_2 = OutboxEventRecord::try_new(
        OutboxEventId::new(),
        shop.clone(),
        "payment.captured",
        &json!({"payment_id": "pay_1"}),
        None,
        now + 10,
    )
    .expect("rec 2");
    let rec_fail = OutboxEventRecord::try_new(
        OutboxEventId::new(),
        shop.clone(),
        "broken.webhook",
        &json!({"n": 1}),
        None,
        now + 20,
    )
    .expect("rec 3");
    let fail_id = rec_fail.id.clone();

    block_on(store.exec_batch_atomic(vec![
        rec_ok_1.into_insert_stmt(),
        rec_ok_2.into_insert_stmt(),
        rec_fail.into_insert_stmt(),
    ]))
    .expect("seed outbox");

    let mock = MockOutboxDispatcher::default();
    mock.fail_event_name("broken.webhook");

    let report_1 = block_on(HybridOutboxCoordinator::drain_pending(
        &store,
        &mock,
        OutboxMode::FreeD1Outbox,
        50,
        3,
        now + 100,
    ))
    .expect("drain 1");
    assert_eq!(report_1.claimed, 3);
    assert_eq!(report_1.dispatched, 2);
    assert_eq!(report_1.retried, 1);
    assert_eq!(report_1.dead_lettered, 0);

    // Immediate drain inside 2s backoff must claim 0 due records
    let report_early = block_on(HybridOutboxCoordinator::drain_pending(
        &store,
        &mock,
        OutboxMode::FreeD1Outbox,
        50,
        3,
        now + 500,
    ))
    .expect("drain early");
    assert_eq!(report_early.claimed, 0);

    // Exhaust max_attempts = 3 across backoff windows
    let _ = block_on(HybridOutboxCoordinator::drain_pending(
        &store,
        &mock,
        OutboxMode::FreeD1Outbox,
        50,
        3,
        now + 5_000,
    ))
    .expect("retry 2");
    let report_dead = block_on(HybridOutboxCoordinator::drain_pending(
        &store,
        &mock,
        OutboxMode::FreeD1Outbox,
        50,
        3,
        now + 20_000,
    ))
    .expect("dead letter");
    assert_eq!(report_dead.dead_lettered, 1);

    let row = block_on(store.query_one_opt(
        "SELECT status FROM outbox_events WHERE id = ?",
        vec![fail_id.as_str().into()],
    ))
    .expect("query fail")
    .expect("row exists");
    assert_eq!(row.get("status").and_then(|v| v.as_str()), Some("DEAD_LETTER"));

    // Queue mode tracks queue dispatch label cleanly
    let rec_q = OutboxEventRecord::try_new(
        OutboxEventId::new(),
        shop,
        "order.shipped",
        &json!({"ful_id": "ful_1"}),
        None,
        now + 25_000,
    )
    .expect("rec q");
    block_on(store.exec_batch_atomic(vec![rec_q.into_insert_stmt()])).expect("seed q");
    let q_report = block_on(HybridOutboxCoordinator::drain_pending(
        &store,
        &mock,
        OutboxMode::CfQueue,
        50,
        3,
        now + 25_100,
    ))
    .expect("drain queue mode");
    assert_eq!(q_report.dispatched, 1);
    assert_eq!(mock.last_mode(), Some(OutboxMode::CfQueue));
}
