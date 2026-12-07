//! Structured internal promotion domain errors mapped cleanly into `EngineError`.

use storeos_kernel::types::EngineError;
use thiserror::Error;

/// Internal error variants keeping domain logic concise while mapping cleanly to `EngineError`.
#[derive(Debug, Error)]
pub enum PromotionModuleError {
    #[error("{message}")]
    Validation {
        code: &'static str,
        message: String,
    },
    #[error("{message}")]
    Conflict { message: String },
    #[error("Promotion entity '{entity}' with id '{id}' not found")]
    NotFound { entity: &'static str, id: String },
    #[error("{message}")]
    Internal { message: String },
}

impl From<PromotionModuleError> for EngineError {
    fn from(err: PromotionModuleError) -> Self {
        match err {
            PromotionModuleError::Validation { code, message } => {
                EngineError::Validation { code, message }
            }
            PromotionModuleError::Conflict { message } => EngineError::Conflict { message },
            PromotionModuleError::NotFound { entity, id } => EngineError::NotFound {
                entity: entity.to_string(),
                id,
            },
            PromotionModuleError::Internal { message } => EngineError::Permanent(message),
        }
    }
}

/// Validates optimistic-concurrency update or guarded atomic insert affected exactly one row.
pub fn ensure_occ_updated(
    rows_affected: u64,
    entity: &'static str,
    id: &str,
) -> Result<(), EngineError> {
    if rows_affected == 0 {
        return Err(PromotionModuleError::Conflict {
            message: format!("Optimistic concurrency conflict updating {entity} '{id}'"),
        }
        .into());
    }
    Ok(())
}
