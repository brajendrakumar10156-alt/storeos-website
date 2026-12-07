//! Real in-memory SQLite (`rusqlite`) & `RaceSqlStore` harness for `storeos-platform-billing`.
#![allow(clippy::expect_used, dead_code)]

use crate::migrations::apply_migrations;
use futures::executor::block_on;
use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::RefCell;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, EngineError, PublishableKeyId, RequestContext, RoleId, ShopId,
    SubscriptionState, UserId,
};
use storeos_mod_common::OUTBOX_TABLE_SQL;

pub struct SqlitePlatformStore {
    pub(crate) conn: RefCell<Connection>,
    pub(crate) race_pre_stmt: RefCell<Option<SqlStmt>>,
}

impl Default for SqlitePlatformStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SqlitePlatformStore {
    pub fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open sqlite");
        conn.execute_batch(OUTBOX_TABLE_SQL).expect("outbox sql");
        Self {
            conn: RefCell::new(conn),
            race_pre_stmt: RefCell::new(None),
        }
    }

    pub fn arm_race_once(&self, stmt: SqlStmt) {
        *self.race_pre_stmt.borrow_mut() = Some(stmt);
    }

    pub fn table_exists(&self, table: &str) -> bool {
        let conn = self.conn.borrow();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
                [table],
                |row| row.get(0),
            )
            .unwrap_or(0);
        count == 1
    }
}

fn to_params(params: &[SqlValue]) -> Vec<RusqliteValue> {
    params
        .iter()
        .map(|p| match p {
            SqlValue::Null => RusqliteValue::Null,
            SqlValue::Int(i) => RusqliteValue::Integer(*i),
            SqlValue::Real(f) => RusqliteValue::Real(*f),
            SqlValue::Text(s) => RusqliteValue::Text(s.clone()),
            SqlValue::Bool(b) => RusqliteValue::Integer(i64::from(*b)),
            SqlValue::Blob(bytes) => RusqliteValue::Blob(bytes.clone()),
        })
        .collect()
}

fn map_sqlite_err(err: rusqlite::Error) -> EngineError {
    if let rusqlite::Error::SqliteFailure(inner, Some(ref msg)) = err
        && (inner.code == ErrorCode::ConstraintViolation || msg.contains("constraint failed"))
    {
        return EngineError::Conflict { message: msg.clone() };
    }
    EngineError::Permanent(format!("SQLite platform_billing test error: {err}"))
}

fn cell_to_json(cell: ValueRef<'_>) -> Result<Value, EngineError> {
    match cell {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(i) => Ok(Value::Number(i.into())),
        ValueRef::Real(f) => Number::from_f64(f)
            .map(Value::Number)
            .ok_or_else(|| EngineError::Permanent("Non-finite float".to_string())),
        ValueRef::Text(bytes) => Ok(Value::String(
            std::str::from_utf8(bytes)
                .map_err(|e| EngineError::Permanent(format!("UTF-8 error: {e}")))?
                .to_string(),
        )),
        ValueRef::Blob(bytes) => Ok(Value::String(hex::encode(bytes))),
    }
}

fn exec_single_stmt(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<SqlQueryResult, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
    let bound = to_params(params);
    let col_count = stmt.column_count();
    if col_count > 0 {
        let col_names: Vec<String> = (0..col_count)
            .map(|idx| stmt.column_name(idx).unwrap_or("").to_string())
            .collect();
        let mut rows_out = Vec::new();
        let mut rows = stmt.query(params_from_iter(bound)).map_err(map_sqlite_err)?;
        while let Some(row) = rows.next().map_err(map_sqlite_err)? {
            let mut map = Map::new();
            for (idx, name) in col_names.iter().enumerate() {
                map.insert(name.clone(), cell_to_json(row.get_ref(idx).map_err(map_sqlite_err)?)?);
            }
            rows_out.push(map);
        }
        return Ok(SqlQueryResult { rows: rows_out, rows_affected: 0 });
    }
    let changed = stmt.execute(params_from_iter(bound)).map_err(map_sqlite_err)?;
    Ok(SqlQueryResult {
        rows: Vec::new(),
        rows_affected: u64::try_from(changed).unwrap_or(0),
    })
}

impl SqlStore for SqlitePlatformStore {
    fn current_bookmark(&self) -> Option<String> {
        None
    }

    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            SqlStmt::new(sql, params.clone()).validate()?;
            let conn = self.conn.borrow();
            exec_single_stmt(&conn, sql, &params)
        })
    }

    fn query_one_opt<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let res = self.query_all(sql, params).await?;
            Ok(res.rows.into_iter().next())
        })
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if stmts.len() > MAX_D1_BATCH_STATEMENTS {
                return Err(EngineError::Validation {
                    code: "BATCH_TOO_LARGE",
                    message: "Exceeded D1 batch limit".to_string(),
                });
            }
            for stmt in &stmts {
                stmt.validate()?;
            }
            let race = self.race_pre_stmt.borrow_mut().take();
            let conn = self.conn.borrow();
            conn.execute_batch("SAVEPOINT sp_pb_batch").map_err(map_sqlite_err)?;
            let mut out = Vec::with_capacity(stmts.len());
            if let Some(race_stmt) = race {
                race_stmt.validate()?;
                if let Err(err) = exec_single_stmt(&conn, &race_stmt.sql, &race_stmt.params) {
                    let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT sp_pb_batch; RELEASE SAVEPOINT sp_pb_batch");
                    return Err(err);
                }
            }
            for stmt in &stmts {
                match exec_single_stmt(&conn, &stmt.sql, &stmt.params) {
                    Ok(res) => out.push(res),
                    Err(err) => {
                        let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT sp_pb_batch; RELEASE SAVEPOINT sp_pb_batch");
                        return Err(err);
                    }
                }
            }
            conn.execute_batch("RELEASE SAVEPOINT sp_pb_batch").map_err(map_sqlite_err)?;
            Ok(out)
        })
    }
}

#[derive(Default)]
pub struct TestEventSink {
    pub events: RefCell<Vec<DomainEventEnvelope>>,
}

impl EventSink for TestEventSink {
    fn publish<'a>(&'a self, envelope: DomainEventEnvelope) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.events.borrow_mut().push(envelope);
            Ok(())
        })
    }
}

impl TestEventSink {
    pub fn events_snapshot(&self) -> Vec<DomainEvent> {
        self.events.borrow().iter().map(|e| e.event.clone()).collect()
    }
}

pub fn founder_ctx(shop: &ShopId) -> RequestContext {
    RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin {
            user_id: UserId::new(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("founder ctx")
}

pub fn owner_ctx(shop: &ShopId, state: SubscriptionState) -> RequestContext {
    RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["*:*".to_string()],
        },
        CurrencyCode::INR,
        state,
    )
    .expect("owner ctx")
}

pub fn guest_ctx(shop: &ShopId) -> RequestContext {
    RequestContext::try_new(
        shop.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.example.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("guest ctx")
}

pub fn bootstrap_all(now_ms: i64) -> (SqlitePlatformStore, TestEventSink) {
    let store = SqlitePlatformStore::new();
    let sink = TestEventSink::default();
    block_on(storeos_store::apply_migrations(&store, now_ms)).expect("store mig");
    block_on(storeos_tax::apply_migrations(&store, now_ms)).expect("tax mig");
    block_on(apply_migrations(&store, now_ms)).expect("pb mig");
    (store, sink)
}
