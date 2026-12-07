//! Hybrid Outbox Dispatcher (`FreeD1Outbox` Mode A, `CfQueue` Mode B, `NativeTokio`, `Mock`)
//! with deterministic exponential backoff retries and `DEAD_LETTER` isolation.

use crate::runtime::config::OutboxMode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashSet;
use storeos_kernel::db::{OutboxEventRecord, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{BoxLocal, EngineError, OutboxEventId, ShopId};

const BASE_BACKOFF_MS: i64 = 2_000;
const MAX_BACKOFF_MS: i64 = 300_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxBatchReport {
    pub claimed: u32,
    pub dispatched: u32,
    pub retried: u32,
    pub dead_lettered: u32,
}

pub trait OutboxDispatcher {
    fn dispatch_record<'a>(
        &'a self,
        mode: OutboxMode,
        record: &'a OutboxEventRecord,
    ) -> BoxLocal<'a, ()>;
}

/// Mode A & Native dispatcher delivering transactional outbox records in-process or to an edge hook.
#[derive(Default)]
pub struct FreeTierOutboxDispatcher {
    delivered: RefCell<Vec<OutboxEventId>>,
}

impl FreeTierOutboxDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn delivered_count(&self) -> usize {
        self.delivered.borrow().len()
    }
}

impl OutboxDispatcher for FreeTierOutboxDispatcher {
    fn dispatch_record<'a>(
        &'a self,
        _mode: OutboxMode,
        record: &'a OutboxEventRecord,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.delivered.borrow_mut().push(record.id.clone());
            Ok(())
        })
    }
}

#[cfg(feature = "runtime-cloudflare")]
pub struct QueueOutboxDispatcher {
    queue: worker::Queue,
}

#[cfg(feature = "runtime-cloudflare")]
impl QueueOutboxDispatcher {
    pub fn new(queue: worker::Queue) -> Self {
        Self { queue }
    }
}

#[cfg(feature = "runtime-cloudflare")]
impl OutboxDispatcher for QueueOutboxDispatcher {
    fn dispatch_record<'a>(
        &'a self,
        mode: OutboxMode,
        record: &'a OutboxEventRecord,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            if mode == OutboxMode::CfQueue {
                self.queue
                    .send(record)
                    .await
                    .map_err(|e| EngineError::Transient(format!("CF Queue send failed: {e}")))?;
            }
            Ok(())
        })
    }
}

#[derive(Default)]
pub struct MockOutboxDispatcher {
    dispatched: RefCell<Vec<(OutboxMode, OutboxEventRecord)>>,
    failing_event_names: RefCell<HashSet<String>>,
    last_mode: RefCell<Option<OutboxMode>>,
}

impl MockOutboxDispatcher {
    pub fn fail_event_name(&self, event_name: &str) {
        self.failing_event_names
            .borrow_mut()
            .insert(event_name.to_string());
    }

    pub fn clear_failures(&self) {
        self.failing_event_names.borrow_mut().clear();
    }

    pub fn dispatched_records(&self) -> Vec<(OutboxMode, OutboxEventRecord)> {
        self.dispatched.borrow().clone()
    }

    pub fn last_mode(&self) -> Option<OutboxMode> {
        *self.last_mode.borrow()
    }
}

impl OutboxDispatcher for MockOutboxDispatcher {
    fn dispatch_record<'a>(
        &'a self,
        mode: OutboxMode,
        record: &'a OutboxEventRecord,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            *self.last_mode.borrow_mut() = Some(mode);
            if self.failing_event_names.borrow().contains(&record.event_name) {
                return Err(EngineError::Transient(format!(
                    "Injected dispatch failure for {}",
                    record.event_name
                )));
            }
            self.dispatched.borrow_mut().push((mode, record.clone()));
            Ok(())
        })
    }
}

pub struct HybridOutboxCoordinator;

fn compute_backoff_ms(attempts: u32) -> i64 {
    let shift = attempts.saturating_sub(1).min(8);
    let factor = 1_i64.checked_shl(shift).unwrap_or(256);
    BASE_BACKOFF_MS.saturating_mul(factor).min(MAX_BACKOFF_MS)
}

impl HybridOutboxCoordinator {
    pub async fn drain_pending(
        store: &dyn SqlStore,
        dispatcher: &dyn OutboxDispatcher,
        mode: OutboxMode,
        limit: u32,
        max_attempts: u32,
        now_ms: i64,
    ) -> Result<OutboxBatchReport, EngineError> {
        let clamped_limit = i64::from(limit.clamp(1, 100));
        let rows = store
            .query_all(
                "SELECT o.id, o.shop_id, o.event_name, o.payload_json, o.event_group_id, \
                 o.created_at_ms, COALESCE(r.attempts, 0) AS attempts \
                 FROM outbox_events o \
                 LEFT JOIN orchestrator_outbox_retries r ON o.id = r.outbox_id \
                 WHERE o.status = 'PENDING' \
                   AND (r.next_retry_at_ms IS NULL OR r.next_retry_at_ms <= ?) \
                 ORDER BY o.created_at_ms ASC, o.id ASC LIMIT ?",
                vec![now_ms.into(), clamped_limit.into()],
            )
            .await?;

        let mut report = OutboxBatchReport::default();
        let mut stmts: Vec<SqlStmt> = Vec::new();
        let safe_max_attempts = max_attempts.max(1);

        for row in rows.rows {
            let Some(rec) = parse_outbox_row(&row) else {
                continue;
            };
            let prev_attempts = row
                .get("attempts")
                .and_then(Value::as_i64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0);
            report.claimed = report.claimed.saturating_add(1);

            match dispatcher.dispatch_record(mode, &rec).await {
                Ok(()) => {
                    report.dispatched = report.dispatched.saturating_add(1);
                    stmts.push(SqlStmt::new(
                        "UPDATE outbox_events SET status = 'DISPATCHED' WHERE id = ? AND status = 'PENDING'",
                        vec![rec.id.as_str().into()],
                    ));
                    if prev_attempts > 0 {
                        stmts.push(SqlStmt::new(
                            "DELETE FROM orchestrator_outbox_retries WHERE outbox_id = ?",
                            vec![rec.id.as_str().into()],
                        ));
                    }
                }
                Err(err) => {
                    let next_attempts = prev_attempts.saturating_add(1);
                    let err_msg: String = err.to_string().chars().take(240).collect();
                    if next_attempts >= safe_max_attempts {
                        report.dead_lettered = report.dead_lettered.saturating_add(1);
                        stmts.push(SqlStmt::new(
                            "UPDATE outbox_events SET status = 'DEAD_LETTER' WHERE id = ? AND status = 'PENDING'",
                            vec![rec.id.as_str().into()],
                        ));
                    } else {
                        report.retried = report.retried.saturating_add(1);
                    }
                    let next_retry_at = now_ms.saturating_add(compute_backoff_ms(next_attempts));
                    stmts.push(SqlStmt::new(
                        "INSERT INTO orchestrator_outbox_retries (outbox_id, attempts, next_retry_at_ms, last_error, updated_at_ms) \
                         VALUES (?, ?, ?, ?, ?) \
                         ON CONFLICT(outbox_id) DO UPDATE SET \
                            attempts = excluded.attempts, \
                            next_retry_at_ms = excluded.next_retry_at_ms, \
                            last_error = excluded.last_error, \
                            updated_at_ms = excluded.updated_at_ms",
                        vec![
                            rec.id.as_str().into(),
                            i64::from(next_attempts).into(),
                            next_retry_at.into(),
                            SqlValue::Text(err_msg),
                            now_ms.into(),
                        ],
                    ));
                }
            }
        }

        if !stmts.is_empty() {
            for chunk in stmts.chunks(80) {
                store.exec_batch_atomic(chunk.to_vec()).await?;
            }
        }
        Ok(report)
    }

    pub async fn dispatch_after_commit(
        store: &dyn SqlStore,
        dispatcher: &dyn OutboxDispatcher,
        mode: OutboxMode,
        max_attempts: u32,
        now_ms: i64,
    ) -> Result<OutboxBatchReport, EngineError> {
        Self::drain_pending(store, dispatcher, mode, 20, max_attempts, now_ms).await
    }
}

fn parse_outbox_row(row: &serde_json::Map<String, Value>) -> Option<OutboxEventRecord> {
    let id = OutboxEventId::parse(row.get("id")?.as_str()?).ok()?;
    let shop_id = ShopId::parse(row.get("shop_id")?.as_str()?).ok()?;
    let event_name = row.get("event_name")?.as_str()?.to_string();
    let payload_json = row.get("payload_json")?.as_str()?.to_string();
    let event_group_id = row
        .get("event_group_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let created_at_ms = row.get("created_at_ms")?.as_i64()?;
    Some(OutboxEventRecord {
        id,
        shop_id,
        event_name,
        payload_json,
        event_group_id,
        created_at_ms,
    })
}
