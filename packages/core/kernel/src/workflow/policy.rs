//! Workflow registry, DAG `StepPolicy`, typed `WorkflowContext` (tenant-bound `ShopId`),
//! and object-safe `WorkflowStep` trait with pure-Rust conditional `should_run` (`when` mirror).

use crate::types::{BoxLocal, EngineError, ShopId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreWorkflowDescriptor {
    pub workflow_id: String,
    pub description: String,
    pub global_timeout_ms: Option<i64>,
    pub retention_secs: u64,
    pub idempotent: bool,
    pub schedule_cron: Option<String>,
}

#[derive(Debug, Default)]
pub struct StoreWorkflowRegistry {
    workflows: RefCell<HashMap<String, StoreWorkflowDescriptor>>,
}

impl StoreWorkflowRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, desc: StoreWorkflowDescriptor) -> Result<(), EngineError> {
        let id = desc.workflow_id.trim();
        if id.is_empty() || id.len() > 128 {
            return Err(EngineError::Validation {
                code: "INVALID_WORKFLOW_ID",
                message: "StoreWorkflow id must be 1..=128 characters".to_string(),
            });
        }
        let mut guard = self.workflows.borrow_mut();
        if guard.contains_key(id) {
            return Err(EngineError::Conflict {
                message: format!("StoreWorkflow '{id}' already registered"),
            });
        }
        guard.insert(id.to_string(), desc);
        Ok(())
    }

    pub fn unregister(&self, workflow_id: &str) -> bool {
        self.workflows.borrow_mut().remove(workflow_id).is_some()
    }

    pub fn get(&self, workflow_id: &str) -> Option<StoreWorkflowDescriptor> {
        self.workflows.borrow().get(workflow_id).cloned()
    }

    pub fn list(&self) -> Vec<StoreWorkflowDescriptor> {
        let mut out: Vec<_> = self.workflows.borrow().values().cloned().collect();
        out.sort_by(|a, b| a.workflow_id.cmp(&b.workflow_id));
        out
    }

    pub fn scheduled_workflows(&self) -> Vec<StoreWorkflowDescriptor> {
        self.list()
            .into_iter()
            .filter(|w| w.schedule_cron.is_some())
            .collect()
    }
}

pub type StoreWorkflow = StoreWorkflowRegistry;

/// Step fault-tolerance, DAG edge, retry backoff, and timeout policy.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepPolicy {
    pub action: String,
    pub r#async: bool,
    pub no_compensation: bool,
    pub continue_on_permanent_failure: bool,
    pub max_retries: u32,
    pub save_response: bool,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default)]
    pub retry_interval_ms: Option<i64>,
    #[serde(default)]
    pub skip_on_permanent_failure: Option<String>,
}

impl StepPolicy {
    pub fn sync(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            r#async: false,
            no_compensation: false,
            continue_on_permanent_failure: false,
            max_retries: 0,
            save_response: true,
            depends_on: Vec::new(),
            timeout_ms: None,
            retry_interval_ms: None,
            skip_on_permanent_failure: None,
        }
    }

    pub fn async_wait(action: impl Into<String>) -> Self {
        Self {
            r#async: true,
            ..Self::sync(action)
        }
    }

    pub fn with_depends_on<I, S>(mut self, deps: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.depends_on = deps.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_timeout_ms(mut self, timeout_ms: i64) -> Self {
        self.timeout_ms = Some(timeout_ms.max(1));
        self
    }

    pub fn with_retries(mut self, max_retries: u32, retry_interval_ms: i64) -> Self {
        self.max_retries = max_retries;
        self.retry_interval_ms = Some(retry_interval_ms.max(0));
        self
    }

    pub fn with_no_compensation(mut self) -> Self {
        self.no_compensation = true;
        self
    }

    pub fn with_continue_on_permanent_failure(mut self) -> Self {
        self.continue_on_permanent_failure = true;
        self
    }

    pub fn with_skip_on_permanent_failure(mut self, target: impl Into<String>) -> Self {
        self.skip_on_permanent_failure = Some(target.into());
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepResponse {
    pub output: Value,
    pub compensate_input: Value,
    pub await_external: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowContext {
    pub shop_id: ShopId,
    pub payload: Value,
    pub invoke: HashMap<String, Value>,
    pub compensate_inputs: HashMap<String, Value>,
}

impl WorkflowContext {
    pub fn new(shop_id: ShopId, payload: Value) -> Self {
        Self {
            shop_id,
            payload,
            invoke: HashMap::new(),
            compensate_inputs: HashMap::new(),
        }
    }
}

/// Object-safe workflow step contract supporting optional `should_run` (`when-then` without globals).
pub trait WorkflowStep {
    fn policy(&self) -> &StepPolicy;

    fn should_run(&self, _ctx: &WorkflowContext) -> bool {
        true
    }

    fn invoke<'a>(&'a self, ctx: &'a WorkflowContext) -> BoxLocal<'a, StepResponse>;

    fn compensate<'a>(
        &'a self,
        comp_input: &'a Value,
        ctx: &'a WorkflowContext,
    ) -> BoxLocal<'a, ()>;
}
