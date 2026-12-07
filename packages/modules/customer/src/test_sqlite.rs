//! Real in-memory SQLite store, domain event recorder, and fixture helpers for `storeos-customer`.
#![allow(clippy::expect_used)]

use crate::inputs::{CreateCustomerInput, UpsertAddressInput};
use crate::models::AddressKind;
use crate::pii_crypto::CustomerPiiKeys;
use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::RefCell;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
    RoleId, SecretString, ShopId, SubscriptionState, UserId,
};

pub struct RealSqliteStore {
    pub(crate) conn: RefCell<Connection>,
}

impl RealSqliteStore {
    pub fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS outbox_events (
                id TEXT PRIMARY KEY,
                shop_id TEXT NOT NULL,
                event_name TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                event_group_id TEXT,
                status TEXT NOT NULL DEFAULT 'PENDING',
                created_at_ms INTEGER NOT NULL
            );",
        )
        .expect("bootstrap outbox_events");
        Self {
            conn: RefCell::new(conn),
        }
    }

    pub fn raw_email_column_is_sealed(&self, cust_id: &CustomerId) -> (Option<String>, Option<String>) {
        let conn = self.conn.borrow();
        conn.query_row(
            "SELECT email_masked, email_sealed FROM customers WHERE id = ?1",
            [cust_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("query raw sealed columns")
    }

    pub fn count_active_rows(&self, table: &str, shop_id: &ShopId) -> i64 {
        let conn = self.conn.borrow();
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE shop_id = ?1 AND deleted_at_ms IS NULL");
        conn.query_row(&sql, [shop_id.as_str()], |r| r.get(0))
            .expect("count active rows")
    }
}

fn to_rusqlite_params(params: &[SqlValue]) -> Result<Vec<RusqliteValue>, EngineError> {
    let mut out = Vec::with_capacity(params.len());
    for p in params {
        let v = match p {
            SqlValue::Null => RusqliteValue::Null,
            SqlValue::Int(i) => RusqliteValue::Integer(*i),
            SqlValue::Real(f) => RusqliteValue::Real(*f),
            SqlValue::Text(s) => RusqliteValue::Text(s.clone()),
            SqlValue::Bool(b) => RusqliteValue::Integer(i64::from(*b)),
            SqlValue::Blob(bytes) => RusqliteValue::Blob(bytes.clone()),
        };
        out.push(v);
    }
    Ok(out)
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
            .ok_or_else(|| EngineError::Permanent("Non-finite float".to_string())),
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes)
                .map_err(|e| EngineError::Permanent(format!("UTF-8 error: {e}")))?;
            Ok(Value::String(s.to_string()))
        }
        ValueRef::Blob(bytes) => {
            let arr = bytes.iter().map(|b| Value::Number((*b).into())).collect();
            Ok(Value::Array(arr))
        }
    }
}

fn exec_single_stmt(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<SqlQueryResult, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
    let bound = to_rusqlite_params(params)?;
    let col_count = stmt.column_count();
    if col_count > 0 {
        let col_names: Vec<String> = (0..col_count)
            .map(|idx| stmt.column_name(idx).unwrap_or("").to_string())
            .collect();
        let mut cursor = stmt.query(params_from_iter(bound)).map_err(map_sqlite_err)?;
        let mut rows = Vec::new();
        while let Some(row) = cursor.next().map_err(map_sqlite_err)? {
            let mut map = Map::new();
            for (idx, name) in col_names.iter().enumerate() {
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

impl SqlStore for RealSqliteStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            SqlStmt::new(sql, params.clone()).validate()?;
            let conn = self.conn.borrow();
            exec_single_stmt(&conn, sql, &params)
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
            let res = exec_single_stmt(&conn, sql, &params)?;
            Ok(res.rows.into_iter().next())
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
                results.push(exec_single_stmt(&tx, &s.sql, &s.params)?);
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok(results)
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("sqlite-mem-customer-test".to_string())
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

pub fn test_pii_keys() -> CustomerPiiKeys {
    CustomerPiiKeys::try_new(
        SecretString::new("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
        SecretString::new("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"),
    )
    .expect("test pii keys")
}

pub fn owner_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id,
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["*".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("owner ctx")
}

pub fn staff_no_pii_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id,
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["customer:read".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("staff no pii")
}

pub fn guest_storefront_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id,
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.storeos.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("guest ctx")
}

pub fn auth_customer_ctx(shop_id: ShopId, cust_id: CustomerId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id,
            customer_id: Some(cust_id),
            sales_channel_id: None,
            origin: "https://shop.storeos.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("auth customer ctx")
}

pub fn india_addr_in(line_1: &str, pincode: &str) -> UpsertAddressInput {
    UpsertAddressInput {
        address_kind: AddressKind::IndiaCourier,
        recipient_name: Some("Aarav Sharma".to_string()),
        house: Some("Flat 402".to_string()),
        street: Some("MG Road".to_string()),
        landmark: Some("Near Metro Gate 2".to_string()),
        line_1: line_1.to_string(),
        city: Some("New Delhi".to_string()),
        postal_code: Some(pincode.to_string()),
        country_code: Some("IN".to_string()),
        phone: Some("9876543210".to_string()),
        ..Default::default()
    }
}

pub fn simple_customer_in(email: Option<&str>, phone: Option<&str>, has_account: bool) -> CreateCustomerInput {
    CreateCustomerInput {
        email: email.map(ToString::to_string),
        phone: phone.map(ToString::to_string),
        first_name: Some("Aarav".to_string()),
        last_name: Some("Sharma".to_string()),
        has_account,
        email_verified: email.is_some() && has_account,
        ..Default::default()
    }
}
