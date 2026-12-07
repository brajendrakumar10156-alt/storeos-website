//! Structured domain errors & optimistic-concurrency SQLite abort guards (`storeos-tracking`).

use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::EngineError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TrackingModuleError {
    #[error("{message}")]
    Validation {
        code: &'static str,
        message: String,
    },
    #[error("{message}")]
    Conflict { message: String },
    #[error("Tracking entity '{entity}' with id '{id}' not found")]
    NotFound { entity: &'static str, id: String },
    #[error("Invalid transition for {entity} from '{from}' to '{to}'")]
    InvalidState {
        entity: &'static str,
        from: String,
        to: String,
    },
}

impl From<TrackingModuleError> for EngineError {
    fn from(err: TrackingModuleError) -> Self {
        match err {
            TrackingModuleError::Validation { code, message } => {
                EngineError::Validation { code, message }
            }
            TrackingModuleError::Conflict { message } => EngineError::Conflict { message },
            TrackingModuleError::NotFound { entity, id } => EngineError::NotFound {
                entity: entity.to_string(),
                id,
            },
            TrackingModuleError::InvalidState { entity, from, to } => {
                EngineError::InvalidStateTransition { entity, from, to }
            }
        }
    }
}

pub fn ensure_occ_updated(
    rows_affected: u64,
    entity: &'static str,
    id: &str,
) -> Result<(), EngineError> {
    if rows_affected == 0 {
        return Err(TrackingModuleError::Conflict {
            message: format!("Optimistic concurrency conflict updating {entity} '{id}'"),
        }
        .into());
    }
    Ok(())
}

/// Atomic SQLite/D1 batch abort guard checking immediately preceding `UPDATE delivery_tasks` (`changes() = 1`).
pub fn occ_abort_delivery_task_stmt() -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO delivery_tasks (id, shop_id, fulfillment_id, created_at_ms, updated_at_ms)
         SELECT 'occ_abort', (SELECT CASE WHEN changes() = 1 THEN 'ok' ELSE NULL END), '', 0, 0 WHERE changes() = 0",
        Vec::new(),
    )
}
