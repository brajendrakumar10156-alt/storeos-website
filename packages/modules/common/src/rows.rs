//! Typed Cloudflare D1 / SQLite row extractors returning clean `EngineError` on schema drift.

use serde_json::{Map, Value};
use storeos_kernel::types::{EngineError, Paise, TypedId};

pub fn row_str(row: &Map<String, Value>, key: &str) -> Result<String, EngineError> {
    row.get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| EngineError::Permanent(format!("Missing text column '{key}' in row")))
}

pub fn row_opt_str(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(ToString::to_string)
}

pub fn row_i64(row: &Map<String, Value>, key: &str) -> Result<i64, EngineError> {
    row.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| EngineError::Permanent(format!("Missing integer column '{key}' in row")))
}

pub fn row_opt_i64(row: &Map<String, Value>, key: &str) -> Option<i64> {
    row.get(key).and_then(Value::as_i64)
}

pub fn row_paise(row: &Map<String, Value>, key: &str) -> Result<Paise, EngineError> {
    Paise(row_i64(row, key)?).validate_d1_safe()
}

pub fn row_typed_id<Tag>(row: &Map<String, Value>, key: &str) -> Result<TypedId<Tag>, EngineError> {
    TypedId::parse(&row_str(row, key)?)
}

pub fn row_opt_typed_id<Tag>(
    row: &Map<String, Value>,
    key: &str,
) -> Result<Option<TypedId<Tag>>, EngineError> {
    match row_opt_str(row, key) {
        Some(raw) if !raw.trim().is_empty() => Ok(Some(TypedId::parse(&raw)?)),
        _ => Ok(None),
    }
}

pub fn row_bool(row: &Map<String, Value>, key: &str) -> Result<bool, EngineError> {
    match row.get(key) {
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(0) => Ok(false),
            Some(1) => Ok(true),
            _ => Err(EngineError::Permanent(format!("Invalid bool int in '{key}'"))),
        },
        _ => Err(EngineError::Permanent(format!("Missing bool column '{key}' in row"))),
    }
}

/// Fail-closed JSON object decoder for persisted `metadata_json` / JSON-map columns.
pub fn row_json_map(
    row: &Map<String, Value>,
    key: &str,
) -> Result<Map<String, Value>, EngineError> {
    match row_opt_str(row, key) {
        None => Ok(Map::new()),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(Map::new());
            }
            let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
                EngineError::Permanent(format!("Corrupted JSON in column '{key}': {e}"))
            })?;
            match parsed {
                Value::Object(map) => Ok(map),
                _ => Err(EngineError::Permanent(format!(
                    "Expected JSON object in column '{key}'"
                ))),
            }
        }
    }
}
