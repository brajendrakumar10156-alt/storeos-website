//! Typed internal cart domain errors mapped cleanly into `EngineError`.

use storeos_kernel::types::EngineError;
use thiserror::Error;

/// Internal cart domain errors mapped deterministically to `EngineError`.
#[derive(Debug, Error)]
pub enum CartModuleError {
    #[error("{message}")]
    Validation {
        code: &'static str,
        message: String,
    },
    #[error("{message}")]
    Conflict { message: String },
    #[error("Cart entity '{entity}' with id '{id}' not found")]
    NotFound { entity: &'static str, id: String },
    #[error("Invalid transition for {entity} from '{from}' to '{to}'")]
    InvalidState {
        entity: &'static str,
        from: String,
        to: String,
    },
    #[error("Forbidden operation '{operation}' on '{resource}'")]
    Forbidden {
        resource: String,
        operation: String,
    },
    #[error("Price tampering detected: expected {expected_minor}, got {got_minor}")]
    PriceTampered { expected_minor: i64, got_minor: i64 },
    #[error("{message}")]
    Internal { message: String },
}

impl From<CartModuleError> for EngineError {
    fn from(err: CartModuleError) -> Self {
        match err {
            CartModuleError::Validation { code, message } => EngineError::Validation { code, message },
            CartModuleError::Conflict { message } => EngineError::Conflict { message },
            CartModuleError::NotFound { entity, id } => EngineError::NotFound {
                entity: entity.to_string(),
                id,
            },
            CartModuleError::InvalidState { entity, from, to } => {
                EngineError::InvalidStateTransition { entity, from, to }
            }
            CartModuleError::Forbidden { resource, operation } => {
                EngineError::Forbidden { resource, operation }
            }
            CartModuleError::PriceTampered {
                expected_minor,
                got_minor,
            } => EngineError::PriceTampered {
                expected_minor,
                got_minor,
            },
            CartModuleError::Internal { message } => EngineError::Permanent(message),
        }
    }
}

/// Ensures OCC updates mutated at least one row.
pub fn ensure_cart_occ(rows_affected: u64, entity: &'static str, id: &str) -> Result<(), EngineError> {
    if rows_affected == 0 {
        return Err(CartModuleError::Conflict {
            message: format!("Optimistic concurrency conflict updating {entity} '{id}'"),
        }
        .into());
    }
    Ok(())
}
