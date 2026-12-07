//! Real in-memory SQLite (`rusqlite`), `RaceSqlStore`, and actor helpers for `storeos-tracking`.
#![allow(clippy::expect_used, dead_code)]

use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::{Cell, RefCell};
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
    RiderId, RoleId, ShopId, SubscriptionState, UserId,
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

    pub fn count_outbox(&self, shop_id: &ShopId) -> i64 {
        let conn = self.conn.borrow();
        conn.query_row(
            "SELECT COUNT(*) FROM outbox_events WHERE shop_id = ?1",
            [shop_id.as_str()],
            |row| row.get(0),
        )
        .expect("count outbox")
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

fn map_sql_err(err: rusqlite::Error) -> EngineError {
    if let rusqlite::Error::SqliteFailure(sqlite_err, ref msg) = err
        && sqlite_err.code == ErrorCode::ConstraintViolation
    {
        let txt = msg.as_deref().unwrap_or("");
        if txt.contains("occ_abort") || txt.contains("NOT NULL constraint failed") {
            return EngineError::Conflict {
                message: "Concurrent update conflict detected by SQLite OCC guard".to_string(),
            };
        }
        return EngineError::Conflict {
            message: format!("SQLite constraint conflict: {txt}"),
        };
    }
    EngineError::Permanent(err.to_string())
}

fn exec_stmt(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<u64, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sql_err)?;
    let changed = stmt
        .execute(params_from_iter(to_params(params)))
        .map_err(map_sql_err)?;
    Ok(u64::try_from(changed).unwrap_or(0))
}

fn query_rows(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<Vec<Map<String, Value>>, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sql_err)?;
    let col_names: Vec<String> = stmt.column_names().iter().map(|s| (*s).to_string()).collect();
    let mut rows = stmt
        .query(params_from_iter(to_params(params)))
        .map_err(map_sql_err)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(map_sql_err)? {
        let mut obj = Map::new();
        for (idx, col) in col_names.iter().enumerate() {
            let val = match row.get_ref(idx).map_err(map_sql_err)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(i) => Value::Number(Number::from(i)),
                ValueRef::Real(r) => Value::String(r.to_string()),
                ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).to_string()),
                ValueRef::Blob(b) => Value::String(format!("blob:{}b", b.len())),
            };
            obj.insert(col.clone(), val);
        }
        out.push(obj);
    }
    Ok(out)
}

impl SqlStore for SqliteTestStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            let conn = self.conn.borrow();
            let rows = query_rows(&conn, sql, &params)?;
            Ok(SqlQueryResult { rows, rows_affected: 0 })
        })
    }

    fn query_one_opt<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let conn = self.conn.borrow();
            Ok(query_rows(&conn, sql, &params)?.into_iter().next())
        })
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if stmts.len() > MAX_D1_BATCH_STATEMENTS {
                return Err(EngineError::Permanent("Exceeded MAX_D1_BATCH_STATEMENTS".into()));
            }
            for s in &stmts {
                s.validate()?;
            }
            let conn = self.conn.borrow();
            conn.execute_batch("BEGIN IMMEDIATE").map_err(map_sql_err)?;
            let mut results = Vec::with_capacity(stmts.len());
            for s in &stmts {
                match exec_stmt(&conn, &s.sql, &s.params) {
                    Ok(rows_affected) => results.push(SqlQueryResult { rows: Vec::new(), rows_affected }),
                    Err(e) => {
                        let _ = conn.execute_batch("ROLLBACK");
                        return Err(e);
                    }
                }
            }
            conn.execute_batch("COMMIT").map_err(map_sql_err)?;
            Ok(results)
        })
    }

    fn current_bookmark(&self) -> Option<String> { None }
}

impl SqlStore for RaceSqlStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        self.inner.query_all(sql, params)
    }
    fn query_one_opt<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, Option<Map<String, Value>>> {
        self.inner.query_one_opt(sql, params)
    }
    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if self.armed.replace(false) && let Some(racer) = self.pre_batch_sql.borrow_mut().take() {
                racer.validate()?;
                let conn = self.inner.conn.borrow();
                exec_stmt(&conn, &racer.sql, &racer.params)?;
            }
            self.inner.exec_batch_atomic(stmts).await
        })
    }
    fn current_bookmark(&self) -> Option<String> { self.inner.current_bookmark() }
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

pub fn rider_ctx(shop_id: ShopId, rider_id: RiderId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::Rider {
            rider_id,
            user_id: Some(UserId::new()),
            shop_id,
            permissions: storeos_kernel::rbac::rider_default_permissions()
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("rider ctx")
}

pub fn storefront_ctx(shop_id: ShopId, customer_id: Option<CustomerId>) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id,
            customer_id,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("storefront ctx")
}
