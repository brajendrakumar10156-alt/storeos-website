//! Durable tenant-scoped workflow checkpoints & OCC `_v` versioned `TransactionStorage`.

use crate::types::{BoxLocal, EngineError, ShopId};
use crate::workflow::fsm::{FlowState, StepState, StepStatus};
use crate::workflow::policy::WorkflowContext;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepCheckpoint {
    pub action: String,
    pub state: StepState,
    pub status: StepStatus,
    pub attempts: u32,
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    #[serde(default)]
    pub deadline_at_ms: Option<i64>,
    #[serde(default)]
    pub next_retry_at_ms: Option<i64>,
}

/// Durable transaction checkpoint persisted per tenant `(shop_id, model_id, transaction_id)`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransactionCheckpoint {
    pub shop_id: ShopId,
    pub model_id: String,
    pub transaction_id: String,
    pub flow_state: FlowState,
    pub version: u64,
    pub completed_order: Vec<String>,
    pub steps: HashMap<String, StepCheckpoint>,
    pub context: WorkflowContext,
    pub errors: Vec<String>,
    #[serde(default)]
    pub started_at_ms: i64,
    #[serde(default)]
    pub global_deadline_ms: Option<i64>,
    #[serde(default)]
    pub cancelled_at_ms: Option<i64>,
    #[serde(default)]
    pub timed_out_at_ms: Option<i64>,
    #[serde(default)]
    pub waiting_step: Option<String>,
}

impl TransactionCheckpoint {
    pub fn parse_response_key(key: &str) -> Result<(&str, &str, &str, &str), EngineError> {
        let mut parts = key.split(':');
        let (Some(model), Some(tx), Some(action), Some(kind), None) =
            (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(EngineError::Validation {
                code: "INVALID_RESPONSE_KEY",
                message: "Response key must follow model:tx:action:handler format".to_string(),
            });
        };
        if !matches!(kind, "invoke" | "compensate") {
            return Err(EngineError::Validation {
                code: "INVALID_HANDLER_KIND",
                message: "Handler type must be 'invoke' or 'compensate'".to_string(),
            });
        }
        Ok((model, tx, action, kind))
    }

    pub fn format_response_key(&self, action: &str, kind: &str) -> String {
        format!("{}:{}:{action}:{kind}", self.model_id, self.transaction_id)
    }
}

pub trait TransactionStorage {
    fn get<'a>(
        &'a self,
        shop_id: &'a ShopId,
        model_id: &'a str,
        transaction_id: &'a str,
    ) -> BoxLocal<'a, Option<TransactionCheckpoint>>;

    fn save_checked<'a>(
        &'a self,
        checkpoint: TransactionCheckpoint,
        expected_version: u64,
    ) -> BoxLocal<'a, TransactionCheckpoint>;
}

#[derive(Debug, Default)]
pub struct MemoryWorkflowStorage {
    rows: RefCell<HashMap<String, TransactionCheckpoint>>,
}

impl MemoryWorkflowStorage {
    pub fn new() -> Self {
        Self::default()
    }
}

impl TransactionStorage for MemoryWorkflowStorage {
    fn get<'a>(
        &'a self,
        shop_id: &'a ShopId,
        model_id: &'a str,
        transaction_id: &'a str,
    ) -> BoxLocal<'a, Option<TransactionCheckpoint>> {
        Box::pin(async move {
            let key = format!("{shop_id}:{model_id}:{transaction_id}");
            Ok(self.rows.borrow().get(&key).cloned())
        })
    }

    fn save_checked<'a>(
        &'a self,
        mut checkpoint: TransactionCheckpoint,
        expected_version: u64,
    ) -> BoxLocal<'a, TransactionCheckpoint> {
        Box::pin(async move {
            let key = format!(
                "{}:{}:{}",
                checkpoint.shop_id, checkpoint.model_id, checkpoint.transaction_id
            );
            let mut rows = self.rows.borrow_mut();
            if let Some(existing) = rows.get(&key)
                && existing.version != expected_version
            {
                return Err(EngineError::SkipExecution(format!(
                    "Stale workflow version: expected {expected_version}, found {}",
                    existing.version
                )));
            }
            checkpoint.version = expected_version.saturating_add(1);
            rows.insert(key, checkpoint.clone());
            Ok(checkpoint)
        })
    }
}
