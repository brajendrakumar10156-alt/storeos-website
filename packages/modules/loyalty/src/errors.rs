//! Typed error helpers for `storeos-loyalty`.

use storeos_kernel::types::EngineError;

pub fn val_err(code: &'static str, msg: impl Into<String>) -> EngineError {
    EngineError::Validation {
        code,
        message: msg.into(),
    }
}

pub fn conflict_err(msg: impl Into<String>) -> EngineError {
    EngineError::Conflict {
        message: msg.into(),
    }
}

pub fn not_found_err(entity: &'static str, id: impl Into<String>) -> EngineError {
    EngineError::NotFound {
        entity: entity.to_string(),
        id: id.into(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoyaltyModuleError {
    #[error("{0}")]
    Engine(#[from] EngineError),
}
