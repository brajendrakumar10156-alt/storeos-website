//! Native `rusqlite` `SqlStore` implementation supporting VPS runtime & real SQLite tests.

use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::RefCell;
use std::path::Path;
use storeos_kernel::db::{
    SqlQueryResult, SqlStmt, SqlStore, SqlStoreStats, SqlValue, MAX_D1_BATCH_STATEMENTS,
};
use storeos_kernel::types::{BoxLocal, EngineError, D1_MAX_SAFE_INT};

pub struct SqliteSqlStore {
    conn: RefCell<Connection>,
    last_stats: RefCell<Option<SqlStoreStats>>,
}

impl SqliteSqlStore {
    pub fn in_memory() -> Result<Self, EngineError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| EngineError::Permanent(format!("Failed opening SQLite memory DB: {e}")))?;
        Ok(Self {
            conn: RefCell::new(conn),
            last_stats: RefCell::new(None),
        })
    }

    pub fn open_file(path: impl AsRef<Path>) -> Result<Self, EngineError> {
        let conn = Connection::open(path)
            .map_err(|e| EngineError::Permanent(format!("Failed opening SQLite DB: {e}")))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(map_sqlite_err)?;
        Ok(Self {
            conn: RefCell::new(conn),
            last_stats: RefCell::new(None),
        })
    }

    pub fn table_exists(&self, table_name: &str) -> bool {
        let conn = self.conn.borrow();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
                [table_name],
                |row| row.get(0),
            )
            .unwrap_or(0);
        count == 1
    }
}

fn to_rusqlite_params(params: &[SqlValue]) -> Result<Vec<RusqliteValue>, EngineError> {
    let mut out = Vec::with_capacity(params.len());
    for p in params {
        let mapped = match p {
            SqlValue::Null => RusqliteValue::Null,
            SqlValue::Int(i) => {
                if *i < -D1_MAX_SAFE_INT || *i > D1_MAX_SAFE_INT {
                    return Err(EngineError::MathOverflow);
                }
                RusqliteValue::Integer(*i)
            }
            SqlValue::Real(v) => RusqliteValue::Real(*v),
            SqlValue::Text(s) => RusqliteValue::Text(s.clone()),
            SqlValue::Bool(b) => RusqliteValue::Integer(i64::from(*b)),
            SqlValue::Blob(bytes) => RusqliteValue::Blob(bytes.clone()),
        };
        out.push(mapped);
    }
    Ok(out)
}

fn map_sqlite_err(err: rusqlite::Error) -> EngineError {
    if let rusqlite::Error::SqliteFailure(inner, Some(ref msg)) = err
        && (inner.code == ErrorCode::ConstraintViolation || msg.contains("constraint failed"))
    {
        return EngineError::Conflict {
            message: msg.clone(),
        };
    }
    EngineError::Permanent(format!("SQLite execution error: {err}"))
}

fn cell_to_json(cell: ValueRef<'_>) -> Result<Value, EngineError> {
    match cell {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(i) => Ok(Value::Number(i.into())),
        ValueRef::Real(v) => Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| EngineError::Permanent("Non-finite SQLite Real value".to_string())),
        ValueRef::Text(bytes) => Ok(Value::String(
            std::str::from_utf8(bytes)
                .map_err(|e| EngineError::Permanent(format!("Invalid SQLite UTF-8 text: {e}")))?
                .to_string(),
        )),
        ValueRef::Blob(bytes) => Ok(Value::String(hex::encode(bytes))),
    }
}

fn exec_single_stmt(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<(SqlQueryResult, i64, i64), EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
    let bound = to_rusqlite_params(params)?;
    let col_count = stmt.column_count();
    if col_count > 0 {
        let mut col_names = Vec::with_capacity(col_count);
        for idx in 0..col_count {
            let name = stmt.column_name(idx).unwrap_or("").to_string();
            col_names.push(name);
        }
        let mut rows_out = Vec::new();
        let mut rows = stmt.query(params_from_iter(bound)).map_err(map_sqlite_err)?;
        while let Some(row) = rows.next().map_err(map_sqlite_err)? {
            let mut map = Map::new();
            for (idx, name) in col_names.iter().enumerate() {
                let val = cell_to_json(row.get_ref(idx).map_err(map_sqlite_err)?)?;
                map.insert(name.clone(), val);
            }
            rows_out.push(map);
        }
        let read_cnt = i64::try_from(rows_out.len()).unwrap_or(i64::MAX);
        return Ok((
            SqlQueryResult {
                rows: rows_out,
                rows_affected: 0,
            },
            read_cnt,
            0,
        ));
    }
    let changed = stmt.execute(params_from_iter(bound)).map_err(map_sqlite_err)?;
    let affected = u64::try_from(changed).unwrap_or(0);
    let written = i64::try_from(changed).unwrap_or(i64::MAX);
    Ok((
        SqlQueryResult {
            rows: Vec::new(),
            rows_affected: affected,
        },
        0,
        written,
    ))
}

impl SqlStore for SqliteSqlStore {
    fn current_bookmark(&self) -> Option<String> {
        None
    }

    fn take_last_stats(&self) -> Option<SqlStoreStats> {
        self.last_stats.borrow_mut().take()
    }

    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            SqlStmt::new(sql, params.clone()).validate()?;
            let conn = self.conn.borrow();
            let (res, read_cnt, written_cnt) = exec_single_stmt(&conn, sql, &params)?;
            *self.last_stats.borrow_mut() = Some(SqlStoreStats {
                last_size_after_bytes: None,
                last_rows_read: Some(read_cnt),
                last_rows_written: Some(written_cnt),
            });
            Ok(res)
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
                    message: "Exceeded D1 batch limit".to_string(),
                });
            }
            for stmt in &stmts {
                stmt.validate()?;
            }
            let conn = self.conn.borrow();
            conn.execute_batch("SAVEPOINT sp_storeos_batch")
                .map_err(map_sqlite_err)?;
            let mut out = Vec::with_capacity(stmts.len());
            let mut total_read: i64 = 0;
            let mut total_written: i64 = 0;
            for stmt in &stmts {
                match exec_single_stmt(&conn, &stmt.sql, &stmt.params) {
                    Ok((res, r, w)) => {
                        total_read = total_read.saturating_add(r);
                        total_written = total_written.saturating_add(w);
                        out.push(res);
                    }
                    Err(err) => {
                        let _ = conn.execute_batch(
                            "ROLLBACK TO SAVEPOINT sp_storeos_batch; RELEASE SAVEPOINT sp_storeos_batch",
                        );
                        return Err(err);
                    }
                }
            }
            conn.execute_batch("RELEASE SAVEPOINT sp_storeos_batch")
                .map_err(map_sqlite_err)?;
            *self.last_stats.borrow_mut() = Some(SqlStoreStats {
                last_size_after_bytes: None,
                last_rows_read: Some(total_read),
                last_rows_written: Some(total_written),
            });
            Ok(out)
        })
    }
}
