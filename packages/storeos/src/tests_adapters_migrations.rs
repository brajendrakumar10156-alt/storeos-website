//! Real SQLite TDD tests for `SqliteSqlStore`, `SqlTransactionStorage`,
//! `SqlLockAndIdempotencyStore` & `UnifiedMigrationRunner`.
#![allow(clippy::expect_used)]

use crate::adapters::lock_store::SqlLockAndIdempotencyStore;
use crate::adapters::sqlite_sql_store::SqliteSqlStore;
use crate::adapters::tx_storage::SqlTransactionStorage;
use crate::migrations_runner::UnifiedMigrationRunner;
use futures::executor::block_on;
use serde_json::json;
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue, MAX_D1_SQL_PARAMS};
use storeos_kernel::locking::{IdempotencyOutcome, IdempotencyStore, LinearizableLock};
use storeos_kernel::types::{EngineError, LinearizableKey, LockOwnerToken, ShopId};
use storeos_kernel::workflow::fsm::{FlowState, StepState, StepStatus};
use storeos_kernel::workflow::policy::WorkflowContext;
use storeos_kernel::workflow::storage::{StepCheckpoint, TransactionCheckpoint, TransactionStorage};

#[test]
fn sqlite_store_enforces_atomic_rollback_occ_stats_and_90_param_bound() {
    let store = SqliteSqlStore::in_memory().expect("open memory sqlite");
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "CREATE TABLE t_occ (id TEXT PRIMARY KEY, val TEXT NOT NULL, version INTEGER NOT NULL)",
        vec![],
    )]))
    .expect("create table");

    // Atomic batch rollback: 2nd statement fails duplicate PK -> 1st row MUST roll back
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO t_occ (id, val, version) VALUES (?, ?, ?)",
        vec!["r1".into(), "ok".into(), 1_i64.into()],
    )]))
    .expect("seed r1");

    let fail_batch = block_on(store.exec_batch_atomic(vec![
        SqlStmt::new(
            "INSERT INTO t_occ (id, val, version) VALUES (?, ?, ?)",
            vec!["r2".into(), "should_rollback".into(), 1_i64.into()],
        ),
        SqlStmt::new(
            "INSERT INTO t_occ (id, val, version) VALUES (?, ?, ?)",
            vec!["r1".into(), "dup".into(), 1_i64.into()],
        ),
    ]));
    assert!(matches!(fail_batch, Err(EngineError::Conflict { .. })));

    let row2 = block_on(store.query_one_opt("SELECT id FROM t_occ WHERE id = ?", vec!["r2".into()]))
        .expect("query r2");
    assert!(row2.is_none(), "r2 must have rolled back atomically");

    // Missed OCC WHERE version = 99 yields rows_affected = 0 & stats.last_rows_written = 0
    let upd = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "UPDATE t_occ SET val = ?, version = version + 1 WHERE id = ? AND version = ?",
        vec!["changed".into(), "r1".into(), 99_i64.into()],
    )]))
    .expect("occ miss");
    assert_eq!(upd.first().map(|r| r.rows_affected), Some(0));
    let stats = store.take_last_stats().expect("stats recorded");
    assert_eq!(stats.last_rows_written, Some(0));

    // Excess parameters (> MAX_D1_SQL_PARAMS = 90) fail closed before SQLite runs
    let too_many: Vec<SqlValue> = (0..=MAX_D1_SQL_PARAMS).map(|i| (i as i64).into()).collect();
    let placeholders = vec!["?"; too_many.len()].join(", ");
    let oversized = block_on(store.query_all(&format!("SELECT {placeholders}"), too_many));
    assert!(matches!(oversized, Err(EngineError::Validation { code: "TOO_MANY_SQL_PARAMS", .. })));
}

#[test]
fn unified_migration_runner_applies_and_skips_idempotently_across_store_billing_mail_dbs() {
    let now = 1_778_000_000_000_i64;
    let store_db = SqliteSqlStore::in_memory().expect("store db");
    let billing_db = SqliteSqlStore::in_memory().expect("billing db");
    let _mail_db = SqliteSqlStore::in_memory().expect("mail db");

    let first_store = block_on(UnifiedMigrationRunner::ensure_store_migrated(&store_db, now))
        .expect("store migrate 1");
    #[cfg(feature = "surface-commerce")]
    {
        assert!(first_store.modules_applied >= 24);
        assert!(store_db.table_exists("orders"));
    }
    #[cfg(not(feature = "surface-commerce"))]
    assert!(first_store.modules_applied >= 13);
    assert!(store_db.table_exists("orchestrator_idempotency"));
    assert!(store_db.table_exists("runtime_quota_counters"));
    assert!(!store_db.table_exists("mail_threads"), "mail tables must stay isolated");

    let second_store = block_on(UnifiedMigrationRunner::ensure_store_migrated(&store_db, now + 1_000))
        .expect("store migrate 2");
    assert_eq!(second_store.modules_applied, 0, "second run must fast-skip");

    let first_billing =
        block_on(UnifiedMigrationRunner::ensure_billing_migrated(&billing_db, now))
            .expect("billing migrate 1");
    assert!(first_billing.modules_applied >= 1);
    #[cfg(feature = "surface-billing-ops")]
    assert!(billing_db.table_exists("platform_plans"));
    assert!(billing_db.table_exists("runtime_switch_state"));
    assert_eq!(
        block_on(UnifiedMigrationRunner::ensure_billing_migrated(&billing_db, now + 500))
            .expect("billing migrate 2")
            .modules_applied,
        0
    );

    #[cfg(feature = "surface-billing-ops")]
    {
        let first_mail = block_on(UnifiedMigrationRunner::ensure_mail_migrated(&_mail_db, now))
            .expect("mail migrate 1");
        assert_eq!(first_mail.modules_applied, 1);
        assert!(_mail_db.table_exists("mail_threads"));
    }
}

#[test]
fn sql_lock_idempotency_and_workflow_storage_enforce_ttl_owner_and_occ() {
    let now = 1_778_000_000_000_i64;
    let store = SqliteSqlStore::in_memory().expect("db");
    block_on(UnifiedMigrationRunner::ensure_store_migrated(&store, now)).expect("migrate");

    let now_cell = std::cell::Cell::new(now);
    let locks = SqlLockAndIdempotencyStore::new(&store, || now_cell.get());
    let shop = ShopId::new();
    let key = LinearizableKey::CheckoutIdem {
        shop_id: shop.clone(),
        key: "cart_1".to_string(),
    }
    .to_scoped_key()
    .expect("scoped key");

    let tok1 = block_on(locks.acquire_lock(&key, 30)).expect("acquire 1").expect("held 1");
    assert!(block_on(locks.acquire_lock(&key, 30)).expect("contend").is_none());

    let wrong = LockOwnerToken::new();
    assert!(!block_on(locks.release_lock(&key, &wrong)).expect("wrong owner"));
    assert!(block_on(locks.release_lock(&key, &tok1)).expect("owner release"));

    // Expired lease can be stolen cleanly without unlock
    let tok2 = block_on(locks.acquire_lock(&key, 5)).expect("acquire 2").expect("held 2");
    assert!(!tok2.as_str().is_empty());
    now_cell.set(now + 10_000);
    assert!(block_on(locks.acquire_lock(&key, 30)).expect("steal expired").is_some());

    // Idempotency lifecycle
    let idem_key = LinearizableKey::CheckoutIdem {
        shop_id: shop.clone(),
        key: "k1".to_string(),
    }
    .to_scoped_key()
    .expect("idem key");
    assert_eq!(
        block_on(locks.begin_idempotent(&idem_key, 60)).expect("begin 1"),
        IdempotencyOutcome::FirstRunPending
    );
    assert_eq!(
        block_on(locks.begin_idempotent(&idem_key, 60)).expect("begin 2"),
        IdempotencyOutcome::InProgress
    );
    block_on(locks.complete_idempotent(&idem_key, json!({"order":"ord_1"}), 120)).expect("done");
    assert_eq!(
        block_on(locks.begin_idempotent(&idem_key, 60)).expect("replay"),
        IdempotencyOutcome::CachedComplete(json!({"order":"ord_1"}))
    );

    // Durable TransactionStorage with OCC version guard
    let tx_store = SqlTransactionStorage::new(&store, || now_cell.get());
    let mut cp = TransactionCheckpoint {
        shop_id: shop.clone(),
        model_id: "checkout".into(),
        transaction_id: "tx_1".into(),
        flow_state: FlowState::Invoking,
        version: 0,
        completed_order: Vec::new(),
        steps: HashMap::from([(
            "reserve".into(),
            StepCheckpoint {
                action: "reserve".into(),
                state: StepState::Invoking,
                status: StepStatus::Ok,
                attempts: 1,
                started_at_ms: Some(now),
                deadline_at_ms: None,
                next_retry_at_ms: None,
            },
        )]),
        context: WorkflowContext::new(shop.clone(), json!({})),
        errors: Vec::new(),
        started_at_ms: now,
        global_deadline_ms: None,
        cancelled_at_ms: None,
        timed_out_at_ms: None,
        waiting_step: None,
    };
    cp = block_on(tx_store.save_checked(cp.clone(), 0)).expect("insert v1");
    assert_eq!(cp.version, 1);
    assert!(matches!(
        block_on(tx_store.save_checked(cp.clone(), 0)),
        Err(EngineError::Conflict { .. })
    ));
    let fetched = block_on(tx_store.get(&shop, "checkout", "tx_1"))
        .expect("fetch")
        .expect("present");
    assert_eq!(fetched.version, 1);
}
