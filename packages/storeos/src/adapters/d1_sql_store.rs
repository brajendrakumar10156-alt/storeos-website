//! Cloudflare Workers D1 `SqlStore` adapter enforcing 53-bit integer safety,
//! `<= 90` param guards, meta stats capture (`PlatformQuotaDetector`), and conflict mapping.

use worker::js_sys::Uint8Array;
use serde_json::{Map, Value};
use std::cell::RefCell;
use storeos_kernel::db::{
    SqlQueryResult, SqlStmt, SqlStore, SqlStoreStats, SqlValue, MAX_D1_BATCH_STATEMENTS,
};
use storeos_kernel::types::{BoxLocal, EngineError, D1_MAX_SAFE_INT};
use wasm_bindgen::JsValue;
use worker::d1::{serde_wasm_bindgen, D1Database, D1PreparedStatement, D1Result};

pub struct D1SqlStore {
    db: D1Database,
    last_stats: RefCell<Option<SqlStoreStats>>,
}

impl D1SqlStore {
    pub fn new(db: D1Database) -> Self {
        Self {
            db,
            last_stats: RefCell::new(None),
        }
    }
}

fn sql_values_to_js(params: &[SqlValue]) -> Result<Vec<JsValue>, EngineError> {
    let mut out = Vec::with_capacity(params.len());
    for p in params {
        let js_val = match p {
            SqlValue::Null => JsValue::null(),
            SqlValue::Int(i) => {
                if *i < -D1_MAX_SAFE_INT || *i > D1_MAX_SAFE_INT {
                    return Err(EngineError::MathOverflow);
                }
                serde_wasm_bindgen::to_value(i).map_err(|e| {
                    EngineError::Permanent(format!("Failed encoding D1 integer param: {e}"))
                })?
            }
            SqlValue::Real(v) => JsValue::from(*v),
            SqlValue::Text(s) => JsValue::from_str(s),
            SqlValue::Bool(b) => {
                let n: i32 = if *b { 1 } else { 0 };
                JsValue::from(n)
            }
            SqlValue::Blob(bytes) => Uint8Array::from(bytes.as_slice()).into(),
        };
        out.push(js_val);
    }
    Ok(out)
}

fn map_worker_d1_err(err: worker::Error) -> EngineError {
    let msg = err.to_string();
    if msg.contains("UNIQUE constraint")
        || msg.contains("constraint failed")
        || msg.contains("SQLITE_CONSTRAINT")
    {
        return EngineError::Conflict { message: msg };
    }
    EngineError::Transient(format!("Cloudflare D1 error: {msg}"))
}

fn prepare_stmt(db: &D1Database, stmt: &SqlStmt) -> Result<D1PreparedStatement, EngineError> {
    stmt.validate()?;
    let js_params = sql_values_to_js(&stmt.params)?;
    let prepared = db.prepare(&stmt.sql);
    if js_params.is_empty() {
        Ok(prepared)
    } else {
        prepared.bind(&js_params).map_err(map_worker_d1_err)
    }
}

fn convert_d1_result(res: D1Result) -> Result<(SqlQueryResult, SqlStoreStats), EngineError> {
    if !res.success() {
        let err_msg = res
            .error()
            .unwrap_or_else(|| "Unknown D1 execution error".to_string());
        if err_msg.contains("UNIQUE constraint") || err_msg.contains("constraint failed") {
            return Err(EngineError::Conflict { message: err_msg });
        }
        return Err(EngineError::Permanent(format!("D1 statement failed: {err_msg}")));
    }
    let meta = res.meta().map_err(map_worker_d1_err)?;
    let changes = meta
        .as_ref()
        .and_then(|m| m.changes)
        .and_then(|c| u64::try_from(c).ok())
        .unwrap_or(0);
    let rows_read = meta
        .as_ref()
        .and_then(|m| m.rows_read)
        .and_then(|r| i64::try_from(r).ok());
    let rows_written = meta
        .as_ref()
        .and_then(|m| m.rows_written)
        .and_then(|w| i64::try_from(w).ok());
    let size_after = meta
        .as_ref()
        .and_then(|m| m.size_after)
        .and_then(|s| i64::try_from(s).ok());
    let rows = res
        .results::<Map<String, Value>>()
        .map_err(map_worker_d1_err)?;
    Ok((
        SqlQueryResult {
            rows,
            rows_affected: changes,
        },
        SqlStoreStats {
            last_size_after_bytes: size_after,
            last_rows_read: rows_read,
            last_rows_written: rows_written,
        },
    ))
}

impl SqlStore for D1SqlStore {
    fn current_bookmark(&self) -> Option<String> {
        None
    }

    fn take_last_stats(&self) -> Option<SqlStoreStats> {
        self.last_stats.borrow_mut().take()
    }

    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            let stmt = SqlStmt::new(sql, params);
            let prepared = prepare_stmt(&self.db, &stmt)?;
            let raw_res = prepared.all().await.map_err(map_worker_d1_err)?;
            let (out, stats) = convert_d1_result(raw_res)?;
            *self.last_stats.borrow_mut() = Some(stats);
            Ok(out)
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
            let mut prepared = Vec::with_capacity(stmts.len());
            for stmt in &stmts {
                prepared.push(prepare_stmt(&self.db, stmt)?);
            }
            let raw_results = self.db.batch(prepared).await.map_err(map_worker_d1_err)?;
            let mut out = Vec::with_capacity(raw_results.len());
            let mut total_read: i64 = 0;
            let mut total_written: i64 = 0;
            let mut last_size = None;
            for r in raw_results {
                let (qr, st) = convert_d1_result(r)?;
                total_read = total_read.saturating_add(st.last_rows_read.unwrap_or(0));
                total_written = total_written.saturating_add(st.last_rows_written.unwrap_or(0));
                if st.last_size_after_bytes.is_some() {
                    last_size = st.last_size_after_bytes;
                }
                out.push(qr);
            }
            *self.last_stats.borrow_mut() = Some(SqlStoreStats {
                last_size_after_bytes: last_size,
                last_rows_read: Some(total_read),
                last_rows_written: Some(total_written),
            });
            Ok(out)
        })
    }
}
