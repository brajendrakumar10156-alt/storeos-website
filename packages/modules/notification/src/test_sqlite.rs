//! Shared in-memory SQLite (`rusqlite`) + D1 guard test store for `storeos-notification`.
#![allow(clippy::expect_used, dead_code)]

use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::RefCell;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
    SecretString, ShopId, SubscriptionState, UserId,
};
use storeos_mod_common::OUTBOX_TABLE_SQL;

pub struct RealSqliteStore {
    pub conn: RefCell<Connection>,
}

impl Default for RealSqliteStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RealSqliteStore {
    pub fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open sqlite");
        conn.execute_batch(OUTBOX_TABLE_SQL)
            .expect("bootstrap outbox_events");
        Self {
            conn: RefCell::new(conn),
        }
    }
}

fn to_rusqlite_params(params: &[SqlValue]) -> Vec<RusqliteValue> {
    params
        .iter()
        .map(|p| match p {
            SqlValue::Null => RusqliteValue::Null,
            SqlValue::Bool(b) => RusqliteValue::Integer(i64::from(*b)),
            SqlValue::Int(i) => RusqliteValue::Integer(*i),
            SqlValue::Real(f) => RusqliteValue::Real(*f),
            SqlValue::Text(s) => RusqliteValue::Text(s.clone()),
            SqlValue::Blob(b) => RusqliteValue::Blob(b.clone()),
        })
        .collect()
}

fn map_sqlite_err(err: rusqlite::Error) -> EngineError {
    if let rusqlite::Error::SqliteFailure(inner, Some(ref msg)) = err
        && (inner.code == ErrorCode::ConstraintViolation || msg.contains("UNIQUE constraint failed"))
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
            .ok_or_else(|| EngineError::Permanent("Non-finite float in SQLite row".into())),
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes)
                .map_err(|e| EngineError::Permanent(format!("UTF-8 SQLite error: {e}")))?;
            Ok(Value::String(s.to_string()))
        }
        ValueRef::Blob(bytes) => Ok(Value::Array(
            bytes.iter().map(|b| Value::Number((*b).into())).collect(),
        )),
    }
}

fn exec_single_stmt(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<SqlQueryResult, EngineError> {
    let trimmed = sql.trim_start();
    let p = to_rusqlite_params(params);
    if trimmed.to_ascii_uppercase().starts_with("SELECT") {
        let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
        let cols: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        let mut rows_iter = stmt.query(params_from_iter(p)).map_err(map_sqlite_err)?;
        let mut rows = Vec::new();
        while let Some(row) = rows_iter.next().map_err(map_sqlite_err)? {
            let mut map = Map::new();
            for (idx, name) in cols.iter().enumerate() {
                let cell = row.get_ref(idx).map_err(map_sqlite_err)?;
                map.insert(name.clone(), cell_to_json(cell)?);
            }
            rows.push(map);
        }
        Ok(SqlQueryResult {
            rows,
            rows_affected: 0,
        })
    } else {
        let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
        let affected = stmt.execute(params_from_iter(p)).map_err(map_sqlite_err)?;
        Ok(SqlQueryResult {
            rows: Vec::new(),
            rows_affected: affected as u64,
        })
    }
}

impl SqlStore for RealSqliteStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            let stmt = SqlStmt::new(sql, params);
            stmt.validate()?;
            let conn = self.conn.borrow();
            exec_single_stmt(&conn, &stmt.sql, &stmt.params)
        })
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let stmt = SqlStmt::new(sql, params);
            stmt.validate()?;
            let conn = self.conn.borrow();
            Ok(exec_single_stmt(&conn, &stmt.sql, &stmt.params)?
                .rows
                .into_iter()
                .next())
        })
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if stmts.len() > MAX_D1_BATCH_STATEMENTS {
                return Err(EngineError::Validation {
                    code: "D1_BATCH_TOO_LARGE",
                    message: format!("Batch {} exceeds D1 cap", stmts.len()),
                });
            }
            let mut conn = self.conn.borrow_mut();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let mut results = Vec::with_capacity(stmts.len());
            for s in stmts {
                s.validate()?;
                results.push(exec_single_stmt(&tx, &s.sql, &s.params)?);
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok(results)
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("sqlite-mem-notification-test".into())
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

pub fn platform_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id,
        Actor::PlatformAdmin {
            user_id: UserId::new(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("platform ctx")
}

pub fn customer_ctx(shop_id: ShopId, cust_id: CustomerId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id,
            customer_id: Some(cust_id),
            sales_channel_id: None,
            origin: "https://shop.in".into(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("customer ctx")
}

pub fn test_master_key() -> SecretString {
    SecretString::new("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
}
