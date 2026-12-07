//! Structured internal fulfillment domain errors mapped cleanly into `EngineError`.

use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::EngineError;
use thiserror::Error;

/// Internal fulfillment domain errors keeping module code concise and mapped cleanly to `EngineError`.
#[derive(Debug, Error)]
pub enum FulfillmentModuleError {
    #[error("{message}")]
    Validation {
        code: &'static str,
        message: String,
    },
    #[error("{message}")]
    Conflict { message: String },
    #[error("Fulfillment entity '{entity}' with id '{id}' not found")]
    NotFound { entity: &'static str, id: String },
    #[error("Invalid transition for {entity} from '{from}' to '{to}'")]
    InvalidState {
        entity: &'static str,
        from: String,
        to: String,
    },
    #[error("{message}")]
    Internal { message: String },
}

impl From<FulfillmentModuleError> for EngineError {
    fn from(err: FulfillmentModuleError) -> Self {
        match err {
            FulfillmentModuleError::Validation { code, message } => {
                EngineError::Validation { code, message }
            }
            FulfillmentModuleError::Conflict { message } => EngineError::Conflict { message },
            FulfillmentModuleError::NotFound { entity, id } => EngineError::NotFound {
                entity: entity.to_string(),
                id,
            },
            FulfillmentModuleError::InvalidState { entity, from, to } => {
                EngineError::InvalidStateTransition { entity, from, to }
            }
            FulfillmentModuleError::Internal { message } => EngineError::Permanent(message),
        }
    }
}

/// Ensures optimistic-concurrency update or guarded atomic insert affected at least one row.
pub fn ensure_occ_updated(
    rows_affected: u64,
    entity: &'static str,
    id: &str,
) -> Result<(), EngineError> {
    if rows_affected == 0 {
        return Err(FulfillmentModuleError::Conflict {
            message: format!("Optimistic concurrency conflict updating {entity} '{id}'"),
        }
        .into());
    }
    Ok(())
}

/// Atomic SQLite/D1 batch abort guard checking immediately preceding `UPDATE fulfillments` (`changes() = 1`).
pub fn occ_abort_fulfillment_stmt() -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO fulfillments (id, shop_id, location_id, provider_id, created_at_ms, updated_at_ms)
         SELECT 'occ_abort', (SELECT CASE WHEN changes() = 1 THEN 'ok' ELSE NULL END), '', '', 0, 0 WHERE changes() = 0",
        Vec::new(),
    )
}

/// Atomic SQLite/D1 batch abort guard checking immediately preceding `UPDATE fulfillment_parcels` (`changes() = 1`).
pub fn occ_abort_parcel_stmt() -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO fulfillment_parcels (id, shop_id, fulfillment_id, case_no, length_mm, width_mm, height_mm, net_weight_grams, gross_weight_grams, volumetric_grams, chargeable_grams, created_at_ms)
         SELECT 'occ_abort', (SELECT CASE WHEN changes() = 1 THEN 'ok' ELSE NULL END), '', 1, 1, 1, 1, 0, 0, 0, 0, 0 WHERE changes() = 0",
        Vec::new(),
    )
}
