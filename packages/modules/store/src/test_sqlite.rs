//! Shared real in-memory SQLite (`rusqlite`) & event sink test harness for `storeos-store`.
#![allow(clippy::expect_used)]

use rusqlite::{
    params_from_iter,
    types::{Value as SqlVal, ValueRef},
    Connection, ErrorCode,
};
use serde_json::{Map, Number, Value};
use std::cell::RefCell;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, EngineError, RequestContext, RoleId, ShopId, SubscriptionState,
    UserId,
};

pub(crate) struct MemSqliteStore(pub(crate) RefCell<Connection>);

impl MemSqliteStore {
    pub(crate) fn new() -> Self {
        Self(RefCell::new(Connection::open_in_memory().expect("mem sqlite")))
    }
}

fn map_err(err: rusqlite::Error) -> EngineError {
    if let rusqlite::Error::SqliteFailure(inner, Some(ref msg)) = err
        && (inner.code == ErrorCode::ConstraintViolation || msg.contains("constraint failed"))
    {
        return EngineError::Conflict { message: msg.clone() };
    }
    EngineError::Permanent(err.to_string())
}

fn bind_params(params: &[SqlValue]) -> Vec<SqlVal> {
    params
        .iter()
        .map(|p| match p {
            SqlValue::Null => SqlVal::Null,
            SqlValue::Int(i) => SqlVal::Integer(*i),
            SqlValue::Real(f) => SqlVal::Real(*f),
            SqlValue::Text(s) => SqlVal::Text(s.clone()),
            SqlValue::Bool(b) => SqlVal::Integer(i64::from(*b)),
            SqlValue::Blob(b) => SqlVal::Blob(b.clone()),
        })
        .collect()
}

fn exec_stmt(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<SqlQueryResult, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_err)?;
    let bound = bind_params(params);
    let cols = stmt.column_count();
    if cols > 0 {
        let names: Vec<String> = (0..cols)
            .map(|i| stmt.column_name(i).unwrap_or("").into())
            .collect();
        let mut cur = stmt.query(params_from_iter(bound)).map_err(map_err)?;
        let mut rows = Vec::new();
        while let Some(r) = cur.next().map_err(map_err)? {
            let mut m = Map::new();
            for (idx, name) in names.iter().enumerate() {
                let v = match r.get_ref(idx).map_err(map_err)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(i) => Value::Number(i.into()),
                    ValueRef::Real(f) => {
                        Value::Number(Number::from_f64(f).unwrap_or_else(|| 0.into()))
                    }
                    ValueRef::Text(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
                    ValueRef::Blob(b) => {
                        Value::Array(b.iter().map(|x| Value::Number((*x).into())).collect())
                    }
                };
                m.insert(name.clone(), v);
            }
            rows.push(m);
        }
        Ok(SqlQueryResult {
            rows,
            rows_affected: 0,
        })
    } else {
        let affected = stmt.execute(params_from_iter(bound)).map_err(map_err)?;
        Ok(SqlQueryResult {
            rows: vec![],
            rows_affected: u64::try_from(affected).unwrap_or(0),
        })
    }
}

impl SqlStore for MemSqliteStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move { exec_stmt(&self.0.borrow(), sql, &params) })
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(exec_stmt(&self.0.borrow(), sql, &params)?.rows.into_iter().next()) })
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if stmts.len() > MAX_D1_BATCH_STATEMENTS {
                return Err(EngineError::Permanent("batch > 100".into()));
            }
            let mut conn = self.0.borrow_mut();
            let tx = conn.transaction().map_err(map_err)?;
            let mut out = Vec::with_capacity(stmts.len());
            for s in stmts {
                s.validate()?;
                out.push(exec_stmt(&tx, &s.sql, &s.params)?);
            }
            tx.commit().map_err(map_err)?;
            Ok(out)
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("mem-store-test".into())
    }
}

#[derive(Default)]
pub(crate) struct TestSink(pub(crate) RefCell<Vec<DomainEvent>>);

impl EventSink for TestSink {
    fn publish<'a>(&'a self, env: DomainEventEnvelope) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.0.borrow_mut().push(env.event);
            Ok(())
        })
    }
}

pub(crate) fn owner(shop: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop,
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["*:*".into()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("owner")
}
