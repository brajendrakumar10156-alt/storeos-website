//! Typed domain error helpers for `storeos-gift-card`.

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

pub fn invalid_card_or_pin_err() -> EngineError {
    EngineError::Validation {
        code: "INVALID_GIFT_CARD_OR_PIN",
        message: "Gift card code or PIN is invalid or unavailable".to_string(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GiftCardModuleError {
    #[error("{0}")]
    Engine(#[from] EngineError),
}
