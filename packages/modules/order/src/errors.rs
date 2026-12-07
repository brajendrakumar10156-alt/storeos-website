//! Domain errors for `storeos-order`, mapped cleanly into kernel `EngineError`.

use storeos_kernel::types::EngineError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OrderModuleError {
    #[error("{message}")]
    Validation { code: &'static str, message: String },
    #[error("{entity} '{id}' not found")]
    NotFound { entity: &'static str, id: String },
    #[error("{message}")]
    Conflict { message: String },
    #[error("{operation} forbidden on {resource}")]
    Forbidden { resource: String, operation: String },
}

impl From<OrderModuleError> for EngineError {
    fn from(err: OrderModuleError) -> Self {
        match err {
            OrderModuleError::Validation { code, message } => {
                EngineError::Validation { code, message }
            }
            OrderModuleError::NotFound { entity, id } => EngineError::NotFound {
                entity: entity.to_string(),
                id,
            },
            OrderModuleError::Conflict { message } => EngineError::Conflict { message },
            OrderModuleError::Forbidden {
                resource,
                operation,
            } => EngineError::Forbidden {
                resource,
                operation,
            },
        }
    }
}

pub fn val_err(code: &'static str, msg: impl Into<String>) -> EngineError {
    OrderModuleError::Validation {
        code,
        message: msg.into(),
    }
    .into()
}

pub fn not_found_err(entity: &'static str, id: impl Into<String>) -> EngineError {
    OrderModuleError::NotFound {
        entity,
        id: id.into(),
    }
    .into()
}

pub fn conflict_err(msg: impl Into<String>) -> EngineError {
    OrderModuleError::Conflict {
        message: msg.into(),
    }
    .into()
}

pub fn forbidden_err(resource: &'static str, op: &'static str) -> EngineError {
    OrderModuleError::Forbidden {
        resource: resource.to_string(),
        operation: op.to_string(),
    }
    .into()
}
