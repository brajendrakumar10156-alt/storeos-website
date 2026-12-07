//! Real in-memory SQLite (`rusqlite`), `RaceSqlStore`, and context helpers for `storeos-stock-location`.
#![allow(clippy::expect_used, dead_code)]

use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::{Cell, RefCell};
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
    RoleId, ShopId, SubscriptionState, UserId,
};
use storeos_mod_common::OUTBOX_TABLE_SQL;

pub struct SqliteTestStore {
    pub(crate) conn: RefCell<Connection>,
}

impl Default for SqliteTestStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SqliteTestStore {
    pub fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open sqlite");
        conn.execute_batch(OUTBOX_TABLE_SQL)
            .expect("bootstrap outbox_events");
        Self {
            conn: RefCell::new(conn),
        }
    }

    pub fn table_exists(&self, table: &str) -> bool {
        let conn = self.conn.borrow();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .expect("sqlite_master table");
        count == 1
    }

    pub fn index_exists(&self, index: &str) -> bool {
        let conn = self.conn.borrow();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                [index],
                |row| row.get(0),
            )
            .expect("sqlite_master index");
        count == 1
    }

    pub fn column_exists(&self, table: &str, column: &str) -> bool {
        let conn = self.conn.borrow();
        let sql = format!("PRAGMA table_info({table})");
        let mut stmt = conn.prepare(&sql).expect("pragma table_info");
        let mut rows = stmt.query([]).expect("query table_info");
        while let Some(row) = rows.next().expect("row") {
            let name: String = row.get(1).expect("col name");
            if name == column {
                return true;
            }
        }
        false
    }

    pub fn count_outbox(&self, shop_id: &ShopId) -> i64 {
        let conn = self.conn.borrow();
        conn.query_row(
            "SELECT COUNT(*) FROM outbox_events WHERE shop_id = ?1",
            [shop_id.as_str()],
            |row| row.get(0),
        )
        .expect("count outbox")
    }

    pub fn query_i64(&self, sql: &str, params: &[SqlValue]) -> i64 {
        let conn = self.conn.borrow();
        let mut stmt = conn.prepare(sql).expect("prepare query_i64");
        let bound = to_params(params);
        stmt.query_row(params_from_iter(bound), |row| row.get(0))
            .expect("query_i64")
    }
}

pub struct RaceSqlStore {
    pub inner: SqliteTestStore,
    pub pre_batch_sql: RefCell<Option<SqlStmt>>,
    pub armed: Cell<bool>,
}

impl RaceSqlStore {
    pub fn new(inner: SqliteTestStore) -> Self {
        Self {
            inner,
            pre_batch_sql: RefCell::new(None),
            armed: Cell::new(false),
        }
    }

    pub fn arm_once(&self, stmt: SqlStmt) {
        *self.pre_batch_sql.borrow_mut() = Some(stmt);
        self.armed.set(true);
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
        return EngineError::Conflict {
            message: msg.clone(),
        };
    }
    EngineError::Permanent(format!("SQLite test error: {err}"))
}

fn cell_to_json(cell: ValueRef<'_>) -> Result<Value, EngineError> {
    match cell {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(i) => Ok(Value::Number(i.into())),
        ValueRef::Real(f) => Number::from_f64(f)
            .map(Value::Number)
            .ok_or_else(|| EngineError::Permanent("Non-finite float".to_string())),
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes)
                .map_err(|e| EngineError::Permanent(format!("UTF-8 error: {e}")))?;
            Ok(Value::String(s.to_string()))
        }
        ValueRef::Blob(bytes) => Ok(Value::Array(
            bytes.iter().map(|b| Value::Number((*b).into())).collect(),
        )),
    }
}

fn exec_stmt(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<SqlQueryResult, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
    let bound = to_params(params);
    let cols = stmt.column_count();
    if cols > 0 {
        let names: Vec<String> = (0..cols)
            .map(|i| stmt.column_name(i).unwrap_or("").to_string())
            .collect();
        let mut cursor = stmt.query(params_from_iter(bound)).map_err(map_sqlite_err)?;
        let mut rows = Vec::new();
        while let Some(row) = cursor.next().map_err(map_sqlite_err)? {
            let mut map = Map::new();
            for (idx, name) in names.iter().enumerate() {
                let raw = row.get_ref(idx).map_err(map_sqlite_err)?;
                map.insert(name.clone(), cell_to_json(raw)?);
            }
            rows.push(map);
        }
        let cnt = u64::try_from(rows.len()).unwrap_or(0);
        Ok(SqlQueryResult {
            rows,
            rows_affected: cnt,
        })
    } else {
        let changed = stmt.execute(params_from_iter(bound)).map_err(map_sqlite_err)?;
        Ok(SqlQueryResult {
            rows: Vec::new(),
            rows_affected: changed as u64,
        })
    }
}

impl SqlStore for SqliteTestStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            SqlStmt::new(sql, params.clone()).validate()?;
            let conn = self.conn.borrow();
            exec_stmt(&conn, sql, &params)
        })
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            SqlStmt::new(sql, params.clone()).validate()?;
            let conn = self.conn.borrow();
            Ok(exec_stmt(&conn, sql, &params)?.rows.into_iter().next())
        })
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if stmts.len() > MAX_D1_BATCH_STATEMENTS {
                return Err(EngineError::Validation {
                    code: "D1_BATCH_TOO_LARGE",
                    message: format!("Batch exceeded D1 limit of {MAX_D1_BATCH_STATEMENTS}"),
                });
            }
            let mut conn = self.conn.borrow_mut();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let mut results = Vec::with_capacity(stmts.len());
            for s in stmts {
                s.validate()?;
                results.push(exec_stmt(&tx, &s.sql, &s.params)?);
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok(results)
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("sqlite-mem-stock-location-test".to_string())
    }
}

impl SqlStore for RaceSqlStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        self.inner.query_all(sql, params)
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        self.inner.query_one_opt(sql, params)
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if self.armed.replace(false)
                && let Some(racer) = self.pre_batch_sql.borrow_mut().take()
            {
                racer.validate()?;
                let conn = self.inner.conn.borrow();
                exec_stmt(&conn, &racer.sql, &racer.params)?;
            }
            self.inner.exec_batch_atomic(stmts).await
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        self.inner.current_bookmark()
    }
}

#[derive(Default)]
pub struct RecordingEventSink {
    pub events: RefCell<Vec<DomainEvent>>,
}

impl EventSink for RecordingEventSink {
    fn publish<'a>(&'a self, envelope: DomainEventEnvelope) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.events.borrow_mut().push(envelope.event);
            Ok(())
        })
    }
}

pub fn owner_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id,
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["*:*".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("owner ctx")
}

pub fn storefront_ctx(shop_id: ShopId, customer_id: Option<CustomerId>) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id,
            customer_id,
            sales_channel_id: None,
            origin: "https://shop.storeos.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("storefront ctx")
}
