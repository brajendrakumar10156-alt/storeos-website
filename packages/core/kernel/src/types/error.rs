//! Canonical error classification preserving transient vs permanent workflow semantics
//! without leaking internal SQL, keys, or debug structs in `Display`.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineError {
    Validation { code: &'static str, message: String },
    Unauthorized(String),
    Forbidden { resource: String, operation: String },
    NotFound { entity: String, id: String },
    Conflict { message: String },
    PriceTampered { expected_minor: i64, got_minor: i64 },
    CurrencyMismatch { expected: String, got: String },
    InvalidStateTransition { entity: &'static str, from: String, to: String },
    MathOverflow,
    SubscriptionHalted,
    CircuitOpen { dependency: String, retry_after_secs: u64 },
    QueueWait { position: u64, retry_after_secs: u64 },
    RateLimited { retry_after_secs: u64 },
    SkipExecution(String),
    Transient(String),
    Permanent(String),
}

impl EngineError {
    /// Returns `true` when the workflow step is safe to retry under its `StepPolicy`.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Conflict { .. }
                | Self::CircuitOpen { .. }
                | Self::QueueWait { .. }
                | Self::Transient(_)
        )
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation { code, message } => write!(f, "{code}: {message}"),
            Self::Unauthorized(msg) => write!(f, "UNAUTHORIZED: {msg}"),
            Self::Forbidden { resource, operation } => {
                write!(f, "FORBIDDEN: access denied for {resource}:{operation}")
            }
            Self::NotFound { entity, id } => write!(f, "NOT_FOUND: {entity} '{id}' not found"),
            Self::Conflict { message } => write!(f, "CONFLICT: {message}"),
            Self::PriceTampered { .. } => {
                write!(f, "PRICE_TAMPERED: submitted amount does not match server pricing")
            }
            Self::CurrencyMismatch { expected, got } => {
                write!(f, "CURRENCY_MISMATCH: expected '{expected}', got '{got}'")
            }
            Self::InvalidStateTransition { entity, from, to } => {
                write!(f, "INVALID_TRANSITION: cannot move {entity} from '{from}' to '{to}'")
            }
            Self::MathOverflow => write!(f, "MATH_OVERFLOW: numeric value exceeds safe bounds"),
            Self::SubscriptionHalted => {
                write!(f, "SUBSCRIPTION_HALTED: store subscription is halted for mutations")
            }
            Self::CircuitOpen { dependency, retry_after_secs } => {
                write!(f, "CIRCUIT_OPEN: '{dependency}' unavailable (retry after {retry_after_secs}s)")
            }
            Self::QueueWait { position, retry_after_secs } => {
                write!(f, "QUEUE_WAIT: position {position} (retry after {retry_after_secs}s)")
            }
            Self::RateLimited { retry_after_secs } => {
                write!(f, "RATE_LIMITED: retry after {retry_after_secs}s")
            }
            Self::SkipExecution(reason) => write!(f, "SKIPPED: {reason}"),
            Self::Transient(msg) => write!(f, "TRANSIENT: {msg}"),
            Self::Permanent(msg) => write!(f, "PERMANENT: {msg}"),
        }
    }
}

impl std::error::Error for EngineError {}
