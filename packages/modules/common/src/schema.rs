//! D1 bootstrap schema, idempotent `_schema_migrations`, atomic Outbox commits (respecting
//! `prevent_release_events` & PCI guards), and decoupled core `LinkRegistry`.

use serde_json::Value;
use storeos_kernel::db::{
    OutboxEventRecord, PreflightSchemaGuard, SqlQueryResult, SqlStmt, SqlStore, MAX_D1_BATCH_STATEMENTS,
};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{EngineError, OutboxEventId, RequestContext, ShopId};

pub use crate::links_registry::register_core_module_links;

#[derive(Clone, Copy, Debug)]
pub struct MigrationStep {
    pub version: u32,
    pub statements: &'static [&'static str],
}

pub const MIGRATIONS_META_SQL: &str = "CREATE TABLE IF NOT EXISTS _schema_migrations (
    module_key TEXT NOT NULL,
    version INTEGER NOT NULL,
    applied_at_ms INTEGER NOT NULL,
    PRIMARY KEY (module_key, version)
)";

pub const OUTBOX_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS outbox_events (
    id TEXT PRIMARY KEY,
    shop_id TEXT NOT NULL,
    event_name TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    event_group_id TEXT,
    status TEXT NOT NULL DEFAULT 'PENDING',
    created_at_ms INTEGER NOT NULL
)";

pub const OUTBOX_INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS idx_outbox_status ON outbox_events(shop_id, status, created_at_ms)";

pub const WORKFLOW_EXECUTIONS_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS workflow_executions (
    id TEXT PRIMARY KEY,
    shop_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    transaction_id TEXT NOT NULL,
    flow_state TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    checkpoint_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(shop_id, model_id, transaction_id)
)";

pub const WORKFLOW_EXECUTIONS_INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS idx_workflow_executions_state ON workflow_executions(shop_id, flow_state, updated_at_ms)";

pub async fn apply_module_migrations(
    store: &dyn SqlStore,
    module_key: &str,
    version: u32,
    ddl_statements: &[&str],
    now_ms: i64,
) -> Result<(), EngineError> {
    let clean_key = module_key.trim();
    if clean_key.is_empty() || clean_key.len() > 64 {
        return Err(EngineError::Validation {
            code: "INVALID_MODULE_KEY",
            message: "Module key must be 1..=64 bytes".to_string(),
        });
    }
    if version == 0 {
        return Err(EngineError::Validation {
            code: "INVALID_SCHEMA_VERSION",
            message: "Schema version must be >= 1".to_string(),
        });
    }

    let mut stmts = Vec::with_capacity(ddl_statements.len() + 6);
    for bootstrap in [
        MIGRATIONS_META_SQL,
        OUTBOX_TABLE_SQL,
        OUTBOX_INDEX_SQL,
        WORKFLOW_EXECUTIONS_TABLE_SQL,
        WORKFLOW_EXECUTIONS_INDEX_SQL,
    ] {
        PreflightSchemaGuard::validate_migration_sql(bootstrap)?;
        stmts.push(SqlStmt::new(bootstrap, vec![]));
    }
    for ddl in ddl_statements {
        PreflightSchemaGuard::validate_migration_sql(ddl)?;
        stmts.push(SqlStmt::new(*ddl, vec![]));
    }
    stmts.push(SqlStmt::new(
        "INSERT OR IGNORE INTO _schema_migrations (module_key, version, applied_at_ms) VALUES (?, ?, ?)",
        vec![clean_key.into(), i64::from(version).into(), now_ms.into()],
    ));
    store.exec_batch_atomic(stmts).await.map(|_| ())
}

/// Runs versioned `v1 -> v2 -> ...` incremental D1 migrations strictly above `_schema_migrations.version`
/// while chunking below D1's statement batch cap.
pub async fn apply_versioned_migrations(
    store: &dyn SqlStore,
    module_key: &str,
    steps: &[MigrationStep],
    now_ms: i64,
) -> Result<u32, EngineError> {
    let clean_key = module_key.trim();
    if clean_key.is_empty() || clean_key.len() > 64 {
        return Err(EngineError::Validation {
            code: "INVALID_MODULE_KEY",
            message: "Module key must be 1..=64 bytes".to_string(),
        });
    }
    let mut boot = Vec::with_capacity(5);
    for ddl in [
        MIGRATIONS_META_SQL,
        OUTBOX_TABLE_SQL,
        OUTBOX_INDEX_SQL,
        WORKFLOW_EXECUTIONS_TABLE_SQL,
        WORKFLOW_EXECUTIONS_INDEX_SQL,
    ] {
        PreflightSchemaGuard::validate_migration_sql(ddl)?;
        boot.push(SqlStmt::new(ddl, vec![]));
    }
    store.exec_batch_atomic(boot).await?;

    let ver_row = store
        .query_one_opt(
            "SELECT MAX(version) AS max_ver FROM _schema_migrations WHERE module_key = ?",
            vec![clean_key.into()],
        )
        .await?;
    let current_ver: u32 = ver_row
        .as_ref()
        .and_then(|r| r.get("max_ver"))
        .and_then(Value::as_i64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);

    let mut ordered: Vec<&MigrationStep> = steps.iter().filter(|s| s.version > current_ver).collect();
    ordered.sort_by_key(|s| s.version);

    let mut highest = current_ver;
    let max_chunk = MAX_D1_BATCH_STATEMENTS.saturating_sub(2).max(1);
    for step in ordered {
        if step.version == 0 {
            return Err(EngineError::Validation {
                code: "INVALID_SCHEMA_VERSION",
                message: "Migration step version must be >= 1".to_string(),
            });
        }
        let mut stmts = Vec::with_capacity(step.statements.len() + 1);
        for ddl in step.statements {
            PreflightSchemaGuard::validate_migration_sql(ddl)?;
            stmts.push(SqlStmt::new(*ddl, vec![]));
        }
        let chunks: Vec<&[SqlStmt]> = stmts.chunks(max_chunk).collect();
        let last_idx = chunks.len().saturating_sub(1);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let mut batch = chunk.to_vec();
            if idx == last_idx || stmts.is_empty() {
                batch.push(SqlStmt::new(
                    "INSERT OR IGNORE INTO _schema_migrations (module_key, version, applied_at_ms) VALUES (?, ?, ?)",
                    vec![clean_key.into(), i64::from(step.version).into(), now_ms.into()],
                ));
            }
            store.exec_batch_atomic(batch).await?;
        }
        if stmts.is_empty() {
            store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "INSERT OR IGNORE INTO _schema_migrations (module_key, version, applied_at_ms) VALUES (?, ?, ?)",
                    vec![clean_key.into(), i64::from(step.version).into(), now_ms.into()],
                )])
                .await?;
        }
        highest = highest.max(step.version);
    }
    Ok(highest)
}

/// Payload + optional typed `DomainEvent` committed atomically inside `outbox_events`.
#[derive(Clone, Debug)]
pub struct OutboxMutation {
    pub event_name: String,
    pub payload: Value,
    pub domain_event: Option<DomainEvent>,
}

impl OutboxMutation {
    pub fn named(event_name: impl Into<String>, payload: Value) -> Self {
        Self {
            event_name: event_name.into(),
            payload,
            domain_event: None,
        }
    }

    pub fn with_event(mut self, event: DomainEvent) -> Self {
        self.domain_event = Some(event);
        self
    }

    pub fn from_event(event: DomainEvent) -> Result<Self, EngineError> {
        let name = event.event_name().to_string();
        let payload = serde_json::to_value(&event)
            .map_err(|e| EngineError::Permanent(format!("Failed to serialize domain event: {e}")))?;
        Ok(Self {
            event_name: name,
            payload,
            domain_event: Some(event),
        })
    }
}

/// Atomically persists SQL mutations + `OutboxEventRecord` inside one D1 batch, then
/// publishes post-commit event unless `ctx.resiliency.prevent_release_events` is active.
pub async fn commit_with_outbox(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    mut stmts: Vec<SqlStmt>,
    mutation: OutboxMutation,
    now_ms: i64,
) -> Result<Vec<SqlQueryResult>, EngineError> {
    if let Some(ev) = &mutation.domain_event
        && ev.shop_id() != &ctx.shop_id
    {
        return Err(EngineError::Forbidden {
            resource: "outbox".to_string(),
            operation: "cross_tenant_event".to_string(),
        });
    }

    let record = OutboxEventRecord::try_new(
        OutboxEventId::new(),
        ctx.shop_id.clone(),
        mutation.event_name,
        &mutation.payload,
        ctx.event_group_id.clone(),
        now_ms,
    )?;
    stmts.push(record.into_insert_stmt());

    let results = store.exec_batch_atomic(stmts).await?;
    if !ctx.resiliency.prevent_release_events
        && let Some(ev) = mutation.domain_event
    {
        let envelope = DomainEventEnvelope::new(ev, ctx.event_group_id.clone(), now_ms);
        sink.publish(envelope).await?;
    }
    Ok(results)
}

/// Ensures explicit target `shop_id` checks on system helper paths.
pub fn assert_same_shop(ctx: &RequestContext, target: &ShopId) -> Result<(), EngineError> {
    if &ctx.shop_id != target {
        return Err(EngineError::Forbidden {
            resource: "tenant".to_string(),
            operation: "cross_tenant_access".to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::testing::{test_owner_ctx, StubSqlStore};
    use futures::executor::block_on;
    use storeos_kernel::events::MemoryEventSink;
    use storeos_kernel::links::LinkRegistry;
    use storeos_kernel::types::OrderId;

    #[test]
    fn migrations_and_outbox_respect_prevent_release_events_and_pci_guard() {
        let store = StubSqlStore::new();
        let sink = MemoryEventSink::default();
        let mut ctx = test_owner_ctx(ShopId::new());
        block_on(apply_module_migrations(&store, "store", 1, &[], 1_000)).expect("migrate ok");
        assert_eq!(store.executed_batches.borrow().len(), 1);

        let ev = DomainEvent::OrderPlaced {
            shop_id: ctx.shop_id.clone(),
            order_id: OrderId::new(),
            total_minor: storeos_kernel::types::Paise(50_000),
            currency: storeos_kernel::types::CurrencyCode::INR,
        };
        ctx.resiliency.prevent_release_events = true;
        block_on(commit_with_outbox(
            &store,
            &sink,
            &ctx,
            vec![],
            OutboxMutation::from_event(ev).expect("encode ev"),
            1_001,
        ))
        .expect("outbox ok");
        assert_eq!(store.executed_batches.borrow().len(), 2);
        assert!(sink.events.borrow().is_empty());

        let mut reg = LinkRegistry::new();
        register_core_module_links(&mut reg).expect("plural links ok");
        assert!(reg
            .links_from("fulfillments")
            .iter()
            .any(|l| l.foreign_module == "delivery_tasks" && l.delete_cascade));
        assert!(reg
            .links_from("delivery_tasks")
            .iter()
            .any(|l| l.foreign_module == "trail_archive_manifests" && l.delete_cascade));
        assert!(reg
            .links_from("orders")
            .iter()
            .any(|l| l.foreign_module == "processed_sync_events"));

        let rid = storeos_kernel::types::RiderId::new();
        let rider_actor = storeos_kernel::types::Actor::Rider {
            rider_id: rid.clone(),
            shop_id: ShopId::new(),
            user_id: None,
            permissions: vec![],
        };
        assert_eq!(
            crate::actor_label_for_audit(&rider_actor),
            format!("rider:{rid}")
        );

        store.push_query_one(Some(serde_json::json!({ "max_ver": 1 }).as_object().cloned().unwrap_or_default()));
        let applied = block_on(apply_versioned_migrations(
            &store,
            "stock_location",
            &[
                MigrationStep { version: 1, statements: &[] },
                MigrationStep { version: 2, statements: &["CREATE INDEX IF NOT EXISTS idx_test_v2 ON stock_locations(shop_id)"] },
            ],
            1_002,
        ))
        .expect("v2 upgrade");
        assert_eq!(applied, 2);
    }
}
