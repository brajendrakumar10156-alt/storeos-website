//! Portable `SqlStore` trait, Cloudflare D1 batch/param guards, `OutboxEventRecord`,
//! schema preflight sanitizer, and deterministic `MemorySqlStore`.

use crate::types::{
    reject_pci_or_bank_json, BoxLocal, EngineError, OutboxEventId, Paise, ShopId, TypedId, UlidId,
    D1_MAX_SAFE_INT,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::VecDeque;

pub const MAX_D1_SQL_PARAMS: usize = 90;
pub const MAX_D1_BATCH_STATEMENTS: usize = 100;
pub const MAX_D1_SQL_TEXT_BYTES: usize = 100_000;

const RESERVED_COLUMN_NAMES: &[&str] = &[
    "id", "shop_id", "title", "price", "price_paise", "status", "metadata",
    "is_hidden", "version", "created_at", "updated_at", "deleted_at",
    "select", "insert", "update", "delete", "drop", "alter", "table",
    "where", "from", "join", "union", "pragma", "sqlite_master",
];

/// Typed SQL parameter safely bindable on both Cloudflare D1 and native SQLite.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SqlValue {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Bool(bool),
    Blob(Vec<u8>),
}

impl From<&str> for SqlValue {
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}

impl From<String> for SqlValue {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}

impl From<&String> for SqlValue {
    fn from(v: &String) -> Self {
        Self::Text(v.clone())
    }
}

impl From<i32> for SqlValue {
    fn from(v: i32) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<i64> for SqlValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<Paise> for SqlValue {
    fn from(v: Paise) -> Self {
        Self::Int(v.0)
    }
}

impl From<UlidId> for SqlValue {
    fn from(v: UlidId) -> Self {
        Self::Text(v.as_str().to_string())
    }
}

impl From<&UlidId> for SqlValue {
    fn from(v: &UlidId) -> Self {
        Self::Text(v.as_str().to_string())
    }
}

impl<Tag> From<TypedId<Tag>> for SqlValue {
    fn from(v: TypedId<Tag>) -> Self {
        Self::Text(v.as_str().to_string())
    }
}

impl<Tag> From<&TypedId<Tag>> for SqlValue {
    fn from(v: &TypedId<Tag>) -> Self {
        Self::Text(v.as_str().to_string())
    }
}

impl From<bool> for SqlValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

/// Single parameterized SQL statement (`?` bindings only; enforces D1 safe caps).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SqlStmt {
    pub sql: String,
    pub params: Vec<SqlValue>,
}

impl SqlStmt {
    pub fn new(sql: impl Into<String>, params: Vec<SqlValue>) -> Self {
        Self {
            sql: sql.into(),
            params,
        }
    }

    /// Validates parameter count (`<= 90`), SQL text length, finite floats, and JS 53-bit integer bounds.
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.sql.trim().is_empty() || self.sql.len() > MAX_D1_SQL_TEXT_BYTES {
            return Err(EngineError::Validation {
                code: "INVALID_SQL_LENGTH",
                message: format!("SQL statement length must be in 1..={MAX_D1_SQL_TEXT_BYTES} bytes"),
            });
        }
        if self.params.len() > MAX_D1_SQL_PARAMS {
            return Err(EngineError::Validation {
                code: "TOO_MANY_SQL_PARAMS",
                message: format!(
                    "Statement binds {} params (D1 safe cap is {MAX_D1_SQL_PARAMS})",
                    self.params.len()
                ),
            });
        }
        for p in &self.params {
            if let SqlValue::Int(n) = p
                && (*n < -D1_MAX_SAFE_INT || *n > D1_MAX_SAFE_INT)
            {
                return Err(EngineError::MathOverflow);
            }
            if let SqlValue::Real(v) = p
                && !v.is_finite()
            {
                return Err(EngineError::Validation {
                    code: "NON_FINITE_FLOAT_PARAM",
                    message: "Non-finite floating point SQL parameter is forbidden on D1".to_string(),
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SqlQueryResult {
    pub rows: Vec<Map<String, Value>>,
    pub rows_affected: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlStoreStats {
    pub last_size_after_bytes: Option<i64>,
    pub last_rows_read: Option<i64>,
    pub last_rows_written: Option<i64>,
}

/// Portable storage contract bridging Cloudflare D1 (`worker::D1Database`) and native SQLite tests.
pub trait SqlStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult>;
    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>>;
    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>>;
    fn current_bookmark(&self) -> Option<String>;
    fn take_last_stats(&self) -> Option<SqlStoreStats> {
        None
    }
}

/// Transactional outbox record written in the exact D1 batch as order/payment mutations.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutboxEventRecord {
    pub id: OutboxEventId,
    pub shop_id: ShopId,
    pub event_name: String,
    pub payload_json: String,
    pub event_group_id: Option<String>,
    pub created_at_ms: i64,
}

impl OutboxEventRecord {
    pub fn try_new(
        id: OutboxEventId,
        shop_id: ShopId,
        event_name: impl Into<String>,
        payload: &Value,
        event_group_id: Option<String>,
        created_at_ms: i64,
    ) -> Result<Self, EngineError> {
        reject_pci_or_bank_json(payload)?;
        let name = event_name.into();
        if name.trim().is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_OUTBOX_EVENT_NAME",
                message: "Outbox event name cannot be empty".to_string(),
            });
        }
        let payload_json = serde_json::to_string(payload)
            .map_err(|e| EngineError::Permanent(format!("Failed to serialize outbox payload: {e}")))?;

        Ok(Self {
            id,
            shop_id,
            event_name: name,
            payload_json,
            event_group_id,
            created_at_ms,
        })
    }

    pub fn into_insert_stmt(self) -> SqlStmt {
        let group_param = match self.event_group_id {
            Some(g) => SqlValue::Text(g),
            None => SqlValue::Null,
        };
        SqlStmt::new(
            "INSERT INTO outbox_events (id, shop_id, event_name, payload_json, event_group_id, status, created_at_ms) VALUES (?, ?, ?, ?, ?, 'PENDING', ?)",
            vec![
                self.id.into(),
                self.shop_id.into(),
                self.event_name.into(),
                self.payload_json.into(),
                group_param,
                self.created_at_ms.into(),
            ],
        )
    }
}

/// Preflight guard blocking SQL injection in dynamic column names and D1-forbidden statements.
pub struct PreflightSchemaGuard;

impl PreflightSchemaGuard {
    pub fn validate_column_name(raw: &str) -> Result<(), EngineError> {
        let name = raw.trim();
        let mut bytes = name.bytes();
        let first_ok = bytes.next().is_some_and(|b| b.is_ascii_lowercase());
        let rest_ok = (2..=48).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');

        if !first_ok || !rest_ok {
            return Err(EngineError::Validation {
                code: "UNSAFE_COLUMN_NAME",
                message: format!("Column name '{raw}' must match [a-z][a-z0-9_]{{1,47}}"),
            });
        }
        if RESERVED_COLUMN_NAMES.contains(&name) {
            return Err(EngineError::Validation {
                code: "RESERVED_COLUMN_NAME",
                message: format!("Column name '{name}' is reserved by the core schema"),
            });
        }
        Ok(())
    }

    pub fn validate_migration_sql(sql: &str) -> Result<(), EngineError> {
        let stripped = strip_sql_comments_and_literals(sql);
        for stmt in stripped.split(';') {
            let tokens: Vec<String> = stmt
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(|t| !t.is_empty())
                .map(|t| t.to_ascii_uppercase())
                .collect();
            let Some(first) = tokens.first() else {
                continue;
            };
            if first == "PRAGMA"
                && tokens.iter().any(|t| t == "JOURNAL_MODE")
                && tokens.iter().any(|t| t == "WAL")
            {
                return Err(EngineError::Validation {
                    code: "FORBIDDEN_D1_PRAGMA",
                    message: "PRAGMA journal_mode = WAL is forbidden on Cloudflare D1".to_string(),
                });
            }
            if matches!(
                first.as_str(),
                "BEGIN" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "ATTACH" | "DETACH" | "VACUUM"
            ) || tokens.iter().any(|t| t == "LOAD_EXTENSION")
            {
                return Err(EngineError::Validation {
                    code: "FORBIDDEN_D1_TX_STATEMENT",
                    message: "Forbidden D1 transaction/control statement (use exec_batch_atomic)"
                        .to_string(),
                });
            }
        }
        Ok(())
    }
}

fn strip_sql_comments_and_literals(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;

    while let Some(&b) = bytes.get(i) {
        if b == b'\'' {
            out.push(' ');
            i += 1;
            while let Some(&inner) = bytes.get(i) {
                i += 1;
                if inner == b'\'' {
                    if bytes.get(i) == Some(&b'\'') {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            out.push(' ');
            i += 2;
            while let Some(&c) = bytes.get(i) {
                i += 1;
                if c == b'\n' {
                    break;
                }
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push(' ');
            i += 2;
            let mut closed = false;
            while let Some(pair) = bytes.get(i..i + 2) {
                if pair == b"*/" {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                i = bytes.len();
            }
            continue;
        }
        out.push(char::from(b));
        i += 1;
    }
    out
}

/// Deterministic in-memory `SqlStore` for offline fast tests.
#[derive(Debug, Default)]
pub struct MemorySqlStore {
    executed_batches: RefCell<Vec<Vec<SqlStmt>>>,
    mock_query_responses: RefCell<VecDeque<SqlQueryResult>>,
}

impl MemorySqlStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_mock_result(&self, result: SqlQueryResult) {
        self.mock_query_responses.borrow_mut().push_back(result);
    }

    pub fn executed_batches_count(&self) -> usize {
        self.executed_batches.borrow().len()
    }

    pub fn last_batch(&self) -> Option<Vec<SqlStmt>> {
        self.executed_batches.borrow().last().cloned()
    }
}

impl SqlStore for MemorySqlStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            SqlStmt::new(sql, params).validate()?;
            Ok(self
                .mock_query_responses
                .borrow_mut()
                .pop_front()
                .unwrap_or_default())
        })
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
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
                    message: format!(
                        "Batch contains {} statements (D1 safe cap is {MAX_D1_BATCH_STATEMENTS})",
                        stmts.len()
                    ),
                });
            }
            for stmt in &stmts {
                stmt.validate()?;
                PreflightSchemaGuard::validate_migration_sql(&stmt.sql)?;
            }
            let count = stmts.len();
            self.executed_batches.borrow_mut().push(stmts);
            Ok(vec![
                SqlQueryResult {
                    rows: vec![],
                    rows_affected: 1,
                };
                count
            ])
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("mock-bookmark-01".to_string())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use futures::executor::block_on;
    use serde_json::json;

    #[test]
    fn d1_guards_block_wal_begin_min_int_and_excess_params() {
        let min_int_stmt = SqlStmt::new("SELECT ?", vec![SqlValue::Int(i64::MIN)]);
        assert!(matches!(min_int_stmt.validate(), Err(EngineError::MathOverflow)));

        let too_many = SqlStmt::new("SELECT ?", vec![SqlValue::Int(1); 91]);
        assert!(matches!(
            too_many.validate(),
            Err(EngineError::Validation { code: "TOO_MANY_SQL_PARAMS", .. })
        ));

        assert!(PreflightSchemaGuard::validate_migration_sql(
            "/* comment */ INSERT INTO notes VALUES ('PRAGMA journal_mode = WAL'); /* unclosed"
        )
        .is_ok());

        assert!(matches!(
            PreflightSchemaGuard::validate_migration_sql("PRAGMA journal_mode = WAL;"),
            Err(EngineError::Validation { code: "FORBIDDEN_D1_PRAGMA", .. })
        ));
    }

    #[test]
    fn memory_sql_store_records_outbox_atomic_batch() {
        let store = MemorySqlStore::new();
        let rec = OutboxEventRecord::try_new(
            OutboxEventId::new(),
            ShopId::new(),
            "order.placed",
            &json!({ "order_id": "01J" }),
            Some("grp_1".to_string()),
            1_733_000_000_000,
        )
        .expect("clean outbox record");

        let res = block_on(store.exec_batch_atomic(vec![rec.into_insert_stmt()]))
            .expect("atomic batch ok");
        assert_eq!(res.len(), 1);
        assert_eq!(store.executed_batches_count(), 1);
    }
}
