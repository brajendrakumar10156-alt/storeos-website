//! Hardened `TransactionOrchestrator` with StoreOS safety invariants:
//! zero slice-indexing, tenant-bound `ShopId`, Zero-PCI checkpoint checks, `should_run` (`when`),
//! deadlock-free DAG `continue_on_permanent_failure`, parallel waves, timeouts, and LIFO rollback.

use crate::types::{reject_pci_or_bank_json, EngineError, ShopId};
use crate::workflow::fsm::{transition_state, transition_status, FlowState, StepState, StepStatus};
use crate::workflow::policy::{StepResponse, WorkflowContext, WorkflowStep};
use crate::workflow::storage::{StepCheckpoint, TransactionCheckpoint, TransactionStorage};
use futures::future::join_all;
use serde_json::Value;
use std::collections::HashMap;

const MAX_COMPENSATE_RETRIES: u32 = 3;
const MAX_SYNC_RETRIES: u32 = 10;

#[derive(Clone, Debug)]
pub enum OrchestratorOutcome {
    Completed {
        transaction_id: String,
        context: WorkflowContext,
    },
    WaitingAsync {
        transaction_id: String,
        step_action: String,
        response_idempotency_key: String,
        state: StepState,
        status: StepStatus,
    },
    Reverted {
        transaction_id: String,
        errors: Vec<String>,
    },
}

pub struct TransactionOrchestrator {
    model_id: String,
    steps: Vec<Box<dyn WorkflowStep>>,
    global_timeout_ms: Option<i64>,
}

impl TransactionOrchestrator {
    pub fn new(model_id: impl Into<String>) -> Self {
        Self {
            model_id: model_id.into(),
            steps: Vec::new(),
            global_timeout_ms: None,
        }
    }

    pub fn with_global_timeout_ms(mut self, timeout_ms: i64) -> Self {
        self.global_timeout_ms = Some(timeout_ms.max(1));
        self
    }

    pub fn add_step(&mut self, step: Box<dyn WorkflowStep>) {
        self.steps.push(step);
    }

    /// Validates DAG acyclicity (`O(V + E)` Kahn's sort) with zero direct indexing.
    pub fn validate_dag(&self) -> Result<(), EngineError> {
        let mut index_by_action: HashMap<&str, usize> = HashMap::with_capacity(self.steps.len());
        for (idx, step) in self.steps.iter().enumerate() {
            let action = step.policy().action.as_str();
            if index_by_action.insert(action, idx).is_some() {
                return Err(EngineError::Validation {
                    code: "DUPLICATE_STEP",
                    message: format!("Duplicate workflow step '{action}'"),
                });
            }
        }
        for step in &self.steps {
            let action = step.policy().action.as_str();
            for dep in &step.policy().depends_on {
                if !index_by_action.contains_key(dep.as_str()) {
                    return Err(EngineError::Validation {
                        code: "MISSING_STEP_DEPENDENCY",
                        message: format!("Step '{action}' depends on unknown '{dep}'"),
                    });
                }
                if dep == action {
                    return Err(EngineError::Validation {
                        code: "DAG_CYCLE_DETECTED",
                        message: format!("Step '{action}' cannot depend on itself"),
                    });
                }
            }
        }

        let n = self.steps.len();
        let mut indegree = vec![0_usize; n];
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (idx, step) in self.steps.iter().enumerate() {
            for dep in &step.policy().depends_on {
                if let Some(&dep_idx) = index_by_action.get(dep.as_str()) {
                    if let Some(slot) = indegree.get_mut(idx) {
                        *slot += 1;
                    }
                    if let Some(list) = dependents.get_mut(dep_idx) {
                        list.push(idx);
                    }
                }
            }
        }

        let mut ready: Vec<usize> = (0..n)
            .filter(|&i| indegree.get(i).copied() == Some(0))
            .collect();
        let mut visited = 0_usize;
        while let Some(u) = ready.pop() {
            visited += 1;
            if let Some(children) = dependents.get(u) {
                for &v in children {
                    if let Some(slot) = indegree.get_mut(v) {
                        *slot = slot.saturating_sub(1);
                        if *slot == 0 {
                            ready.push(v);
                        }
                    }
                }
            }
        }
        if visited != n {
            return Err(EngineError::Validation {
                code: "DAG_CYCLE_DETECTED",
                message: format!("Workflow '{}' contains a dependency cycle", self.model_id),
            });
        }
        Ok(())
    }

    pub async fn begin(
        &self,
        storage: &dyn TransactionStorage,
        shop_id: &ShopId,
        transaction_id: &str,
        initial_payload: Value,
    ) -> Result<OrchestratorOutcome, EngineError> {
        self.begin_at(storage, shop_id, transaction_id, initial_payload, 0)
            .await
    }

    pub async fn begin_at(
        &self,
        storage: &dyn TransactionStorage,
        shop_id: &ShopId,
        transaction_id: &str,
        initial_payload: Value,
        now_ms: i64,
    ) -> Result<OrchestratorOutcome, EngineError> {
        self.validate_dag()?;
        reject_pci_or_bank_json(&initial_payload)?;

        if let Some(existing) = storage.get(shop_id, &self.model_id, transaction_id).await? {
            return existing_outcome_for(&existing);
        }

        let mut step_map = HashMap::new();
        for step in &self.steps {
            let action = step.policy().action.clone();
            step_map.insert(
                action.clone(),
                StepCheckpoint {
                    action,
                    state: StepState::NotStarted,
                    status: StepStatus::Idle,
                    attempts: 0,
                    started_at_ms: None,
                    deadline_at_ms: None,
                    next_retry_at_ms: None,
                },
            );
        }

        let global_deadline_ms = self
            .global_timeout_ms
            .filter(|_| now_ms > 0)
            .map(|t| now_ms.saturating_add(t));
        let checkpoint = TransactionCheckpoint {
            shop_id: shop_id.clone(),
            model_id: self.model_id.clone(),
            transaction_id: transaction_id.to_string(),
            flow_state: FlowState::Invoking,
            version: 0,
            completed_order: Vec::new(),
            steps: step_map,
            context: WorkflowContext::new(shop_id.clone(), initial_payload),
            errors: Vec::new(),
            started_at_ms: now_ms,
            global_deadline_ms,
            cancelled_at_ms: None,
            timed_out_at_ms: None,
            waiting_step: None,
        };
        let saved = storage.save_checked(checkpoint, 0).await?;
        self.execute_next_at(storage, saved, now_ms).await
    }

    pub async fn register_step_success_at(
        &self,
        storage: &dyn TransactionStorage,
        shop_id: &ShopId,
        response_idempotency_key: &str,
        webhook_output: Value,
        now_ms: i64,
    ) -> Result<OrchestratorOutcome, EngineError> {
        reject_pci_or_bank_json(&webhook_output)?;
        let (model, tx_id, action, kind) =
            TransactionCheckpoint::parse_response_key(response_idempotency_key)?;
        if model != self.model_id || kind != "invoke" {
            return Err(EngineError::Validation {
                code: "MODEL_MISMATCH",
                message: "Response key does not match workflow orchestrator".to_string(),
            });
        }

        let mut tx = storage
            .get(shop_id, model, tx_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "workflow_execution".to_string(),
                id: tx_id.to_string(),
            })?;
        let step_expired = tx
            .steps
            .get(action)
            .and_then(|s| s.deadline_at_ms)
            .is_some_and(|d| now_ms > 0 && now_ms > d);
        let global_expired = tx.global_deadline_ms.is_some_and(|d| now_ms > 0 && now_ms > d);

        let step_cp = tx.steps.get_mut(action).ok_or_else(|| EngineError::NotFound {
            entity: "workflow_step".to_string(),
            id: action.to_string(),
        })?;
        if step_cp.status != StepStatus::Waiting {
            return Err(EngineError::Conflict {
                message: format!("Step '{action}' is not waiting"),
            });
        }
        if step_expired || global_expired {
            transition_state(&mut step_cp.state, StepState::Timeout)?;
            transition_status(&mut step_cp.status, StepStatus::PermanentFailure)?;
            tx.timed_out_at_ms = Some(now_ms);
            tx.waiting_step = None;
            tx.errors
                .push(format!("Step '{action}' exceeded timeout deadline"));
            return self.rollback_lifo(storage, tx).await;
        }

        transition_state(&mut step_cp.state, StepState::Done)?;
        transition_status(&mut step_cp.status, StepStatus::Ok)?;
        tx.waiting_step = None;
        tx.completed_order.push(action.to_string());
        tx.context.invoke.insert(action.to_string(), webhook_output);

        let expected_v = tx.version;
        let saved = storage.save_checked(tx, expected_v).await?;
        self.execute_next_at(storage, saved, now_ms).await
    }

    pub async fn register_step_failure(
        &self,
        storage: &dyn TransactionStorage,
        shop_id: &ShopId,
        response_idempotency_key: &str,
        reason: impl Into<String>,
    ) -> Result<OrchestratorOutcome, EngineError> {
        let (model, tx_id, action, _) =
            TransactionCheckpoint::parse_response_key(response_idempotency_key)?;
        if model != self.model_id {
            return Err(EngineError::Validation {
                code: "MODEL_MISMATCH",
                message: "Response key does not match workflow orchestrator".to_string(),
            });
        }
        let mut tx = storage
            .get(shop_id, model, tx_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "workflow_execution".to_string(),
                id: tx_id.to_string(),
            })?;
        let step_cp = tx.steps.get_mut(action).ok_or_else(|| EngineError::NotFound {
            entity: "workflow_step".to_string(),
            id: action.to_string(),
        })?;
        if step_cp.status != StepStatus::Waiting {
            return Err(EngineError::Conflict {
                message: format!("Step '{action}' is not waiting"),
            });
        }
        transition_state(&mut step_cp.state, StepState::Failed)?;
        transition_status(&mut step_cp.status, StepStatus::PermanentFailure)?;
        tx.waiting_step = None;
        tx.errors.push(reason.into());
        self.rollback_lifo(storage, tx).await
    }

    pub async fn cancel(
        &self,
        storage: &dyn TransactionStorage,
        shop_id: &ShopId,
        transaction_id: &str,
        reason: impl Into<String>,
        now_ms: i64,
    ) -> Result<OrchestratorOutcome, EngineError> {
        let mut tx = storage
            .get(shop_id, &self.model_id, transaction_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "workflow_execution".to_string(),
                id: transaction_id.to_string(),
            })?;
        match tx.flow_state {
            FlowState::Reverted => {
                return Ok(OrchestratorOutcome::Reverted {
                    transaction_id: tx.transaction_id,
                    errors: tx.errors,
                });
            }
            FlowState::Done | FlowState::Failed | FlowState::Compensating => {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Cannot cancel workflow in terminal/rollback state {:?}",
                        tx.flow_state
                    ),
                });
            }
            _ => {}
        }
        if let Some(waiting) = tx.waiting_step.clone()
            && let Some(cp) = tx.steps.get_mut(&waiting)
            && cp.status == StepStatus::Waiting
        {
            transition_state(&mut cp.state, StepState::Failed)?;
            transition_status(&mut cp.status, StepStatus::PermanentFailure)?;
        }
        tx.waiting_step = None;
        tx.cancelled_at_ms = Some(now_ms);
        tx.errors.push(reason.into());
        self.rollback_lifo(storage, tx).await
    }

    pub async fn sweep_timeout(
        &self,
        storage: &dyn TransactionStorage,
        shop_id: &ShopId,
        transaction_id: &str,
        now_ms: i64,
    ) -> Result<Option<OrchestratorOutcome>, EngineError> {
        let Some(mut tx) = storage.get(shop_id, &self.model_id, transaction_id).await? else {
            return Ok(None);
        };
        if tx.flow_state != FlowState::Invoking {
            return Ok(None);
        }
        let global_expired = tx.global_deadline_ms.is_some_and(|d| now_ms > d);
        let expired_step = tx.waiting_step.as_deref().and_then(|w| {
            tx.steps
                .get(w)
                .filter(|s| s.status == StepStatus::Waiting && s.deadline_at_ms.is_some_and(|d| now_ms > d))
                .map(|_| w.to_string())
        });
        if !global_expired && expired_step.is_none() {
            return Ok(None);
        }
        if let Some(action) = expired_step.or_else(|| tx.waiting_step.clone())
            && let Some(cp) = tx.steps.get_mut(&action)
        {
            let _ = transition_state(&mut cp.state, StepState::Timeout);
            let _ = transition_status(&mut cp.status, StepStatus::PermanentFailure);
        }
        tx.waiting_step = None;
        tx.timed_out_at_ms = Some(now_ms);
        tx.errors
            .push(format!("Workflow '{}' timed out at {now_ms}ms", tx.transaction_id));
        Ok(Some(self.rollback_lifo(storage, tx).await?))
    }

    async fn execute_next_at(
        &self,
        storage: &dyn TransactionStorage,
        mut tx: TransactionCheckpoint,
        now_ms: i64,
    ) -> Result<OrchestratorOutcome, EngineError> {
        let uses_dag = self.steps.iter().any(|s| !s.policy().depends_on.is_empty());
        if !uses_dag {
            return self.execute_serial_at(storage, tx, now_ms).await;
        }
        let allow_fail_map: HashMap<&str, bool> = self
            .steps
            .iter()
            .map(|s| {
                let p = s.policy();
                (p.action.as_str(), p.continue_on_permanent_failure)
            })
            .collect();

        loop {
            if tx.global_deadline_ms.is_some_and(|d| now_ms > 0 && now_ms > d) {
                tx.timed_out_at_ms = Some(now_ms);
                tx.errors
                    .push("Workflow exceeded global timeout deadline".to_string());
                return self.rollback_lifo(storage, tx).await;
            }

            let ready_indices: Vec<usize> = self
                .steps
                .iter()
                .enumerate()
                .filter(|(_, step)| {
                    let policy = step.policy();
                    let state = tx
                        .steps
                        .get(&policy.action)
                        .map_or(StepState::NotStarted, |s| s.state);
                    state == StepState::NotStarted
                        && policy.depends_on.iter().all(|dep| {
                            let allow_failed = allow_fail_map.get(dep.as_str()).copied().unwrap_or(false);
                            tx.steps
                                .get(dep)
                                .is_some_and(|d| d.state.resolves_dag_dependency(allow_failed))
                        })
                })
                .map(|(i, _)| i)
                .collect();

            if ready_indices.is_empty() {
                break;
            }

            let sync_wave: Vec<usize> = ready_indices
                .iter()
                .copied()
                .filter(|&i| self.steps.get(i).is_some_and(|s| !s.policy().r#async))
                .collect();

            if sync_wave.len() > 1 {
                let ctx_snapshot = tx.context.clone();
                let mut futs = Vec::with_capacity(sync_wave.len());
                for &idx in &sync_wave {
                    let Some(step) = self.steps.get(idx) else {
                        continue;
                    };
                    let action = step.policy().action.clone();
                    let cp = ensure_step_checkpoint(&mut tx.steps, &action, now_ms);
                    if !step.should_run(&ctx_snapshot) {
                        transition_state(&mut cp.state, StepState::Skipped)?;
                        transition_status(&mut cp.status, StepStatus::Ok)?;
                        continue;
                    }
                    transition_state(&mut cp.state, StepState::Invoking)?;
                    let max_retries = step.policy().max_retries;
                    let step_ref = step.as_ref();
                    let ctx_ref = &ctx_snapshot;
                    futs.push(async move {
                        let (attempts, res) = invoke_with_retries(step_ref, ctx_ref, max_retries).await;
                        (idx, action, attempts, res)
                    });
                }

                let results = join_all(futs).await;
                let mut hard_failure = false;
                let mut await_action: Option<String> = None;

                for (idx, action, attempts, res) in results {
                    let continue_on_err = self
                        .steps
                        .get(idx)
                        .is_some_and(|s| s.policy().continue_on_permanent_failure);
                    let save_resp = self.steps.get(idx).is_none_or(|s| s.policy().save_response);
                    let timeout_ms = self.steps.get(idx).and_then(|s| s.policy().timeout_ms);
                    let cp = ensure_step_checkpoint(&mut tx.steps, &action, now_ms);
                    cp.attempts = attempts;

                    match res {
                        Ok(resp) => {
                            reject_pci_or_bank_json(&resp.output)?;
                            if save_resp {
                                tx.context.invoke.insert(action.clone(), resp.output);
                            }
                            tx.context
                                .compensate_inputs
                                .insert(action.clone(), resp.compensate_input);
                            if resp.await_external {
                                transition_status(&mut cp.status, StepStatus::Waiting)?;
                                cp.deadline_at_ms = timeout_ms
                                    .filter(|_| now_ms > 0)
                                    .map(|t| now_ms.saturating_add(t.max(1)));
                                tx.waiting_step = Some(action.clone());
                                await_action = Some(action);
                            } else {
                                transition_state(&mut cp.state, StepState::Done)?;
                                transition_status(&mut cp.status, StepStatus::Ok)?;
                                tx.completed_order.push(action);
                            }
                        }
                        Err(err) => {
                            tx.errors.push(format!("{action}: {err}"));
                            transition_state(&mut cp.state, StepState::Failed)?;
                            transition_status(&mut cp.status, StepStatus::PermanentFailure)?;
                            if !continue_on_err {
                                hard_failure = true;
                            }
                        }
                    }
                }
                if hard_failure {
                    return self.rollback_lifo(storage, tx).await;
                }
                if let Some(wait_action) = await_action {
                    let resp_key = tx.format_response_key(&wait_action, "invoke");
                    let expected_v = tx.version;
                    let saved = storage.save_checked(tx, expected_v).await?;
                    return Ok(OrchestratorOutcome::WaitingAsync {
                        transaction_id: saved.transaction_id,
                        step_action: wait_action,
                        response_idempotency_key: resp_key,
                        state: StepState::Invoking,
                        status: StepStatus::Waiting,
                    });
                }
                let expected_v = tx.version;
                tx = storage.save_checked(tx, expected_v).await?;
                continue;
            }

            let Some(&next_idx) = ready_indices.first() else {
                break;
            };
            let Some(step) = self.steps.get(next_idx) else {
                break;
            };
            match self
                .execute_single_step_at(storage, tx, step.as_ref(), now_ms)
                .await?
            {
                SingleStepAdvance::Continue(updated) => tx = *updated,
                SingleStepAdvance::EarlyReturn(outcome) => return Ok(outcome),
            }
        }

        tx.flow_state = FlowState::Done;
        let expected_v = tx.version;
        let finished = storage.save_checked(tx, expected_v).await?;
        Ok(OrchestratorOutcome::Completed {
            transaction_id: finished.transaction_id,
            context: finished.context,
        })
    }

    async fn execute_serial_at(
        &self,
        storage: &dyn TransactionStorage,
        mut tx: TransactionCheckpoint,
        now_ms: i64,
    ) -> Result<OrchestratorOutcome, EngineError> {
        for step in &self.steps {
            let state_now = tx
                .steps
                .get(&step.policy().action)
                .map_or(StepState::NotStarted, |s| s.state);
            if matches!(
                state_now,
                StepState::Done | StepState::Skipped | StepState::SkippedFailure
            ) {
                continue;
            }
            match self
                .execute_single_step_at(storage, tx, step.as_ref(), now_ms)
                .await?
            {
                SingleStepAdvance::Continue(updated) => tx = *updated,
                SingleStepAdvance::EarlyReturn(outcome) => return Ok(outcome),
            }
        }
        tx.flow_state = FlowState::Done;
        let expected_v = tx.version;
        let finished = storage.save_checked(tx, expected_v).await?;
        Ok(OrchestratorOutcome::Completed {
            transaction_id: finished.transaction_id,
            context: finished.context,
        })
    }

    async fn execute_single_step_at(
        &self,
        storage: &dyn TransactionStorage,
        mut tx: TransactionCheckpoint,
        step: &dyn WorkflowStep,
        now_ms: i64,
    ) -> Result<SingleStepAdvance, EngineError> {
        let policy = step.policy();
        let action = policy.action.clone();

        if !step.should_run(&tx.context) {
            let cp = ensure_step_checkpoint(&mut tx.steps, &action, now_ms);
            transition_state(&mut cp.state, StepState::Skipped)?;
            transition_status(&mut cp.status, StepStatus::Ok)?;
            let expected_v = tx.version;
            let saved = storage.save_checked(tx, expected_v).await?;
            return Ok(SingleStepAdvance::Continue(Box::new(saved)));
        }

        {
            let cp = ensure_step_checkpoint(&mut tx.steps, &action, now_ms);
            transition_state(&mut cp.state, StepState::Invoking)?;
        }

        let (attempts, res) = invoke_with_retries(step, &tx.context, policy.max_retries).await;
        match res {
            Ok(resp) => {
                reject_pci_or_bank_json(&resp.output)?;
                if policy.save_response {
                    tx.context.invoke.insert(action.clone(), resp.output);
                }
                tx.context
                    .compensate_inputs
                    .insert(action.clone(), resp.compensate_input);

                let cp = ensure_step_checkpoint(&mut tx.steps, &action, now_ms);
                cp.attempts = attempts;
                if resp.await_external || policy.r#async {
                    transition_status(&mut cp.status, StepStatus::Waiting)?;
                    cp.deadline_at_ms = policy
                        .timeout_ms
                        .filter(|_| now_ms > 0)
                        .map(|t| now_ms.saturating_add(t.max(1)));
                    tx.waiting_step = Some(action.clone());
                    let resp_key = tx.format_response_key(&action, "invoke");
                    let expected_v = tx.version;
                    let saved = storage.save_checked(tx, expected_v).await?;
                    return Ok(SingleStepAdvance::EarlyReturn(
                        OrchestratorOutcome::WaitingAsync {
                            transaction_id: saved.transaction_id,
                            step_action: action,
                            response_idempotency_key: resp_key,
                            state: StepState::Invoking,
                            status: StepStatus::Waiting,
                        },
                    ));
                }

                transition_state(&mut cp.state, StepState::Done)?;
                transition_status(&mut cp.status, StepStatus::Ok)?;
                tx.completed_order.push(action);
                let expected_v = tx.version;
                let saved = storage.save_checked(tx, expected_v).await?;
                Ok(SingleStepAdvance::Continue(Box::new(saved)))
            }
            Err(err) => {
                tx.errors.push(format!("{action}: {err}"));
                let cp = ensure_step_checkpoint(&mut tx.steps, &action, now_ms);
                cp.attempts = attempts;
                cp.next_retry_at_ms = policy
                    .retry_interval_ms
                    .filter(|_| err.is_transient() && now_ms > 0)
                    .map(|iv| now_ms.saturating_add(iv.max(1)));
                transition_state(&mut cp.state, StepState::Failed)?;
                transition_status(&mut cp.status, StepStatus::PermanentFailure)?;
                if policy.continue_on_permanent_failure {
                    let expected_v = tx.version;
                    let saved = storage.save_checked(tx, expected_v).await?;
                    return Ok(SingleStepAdvance::Continue(Box::new(saved)));
                }
                if let Some(target_action) = &policy.skip_on_permanent_failure {
                    mark_skipped_failure(&self.steps, &mut tx, &action, target_action);
                    let expected_v = tx.version;
                    let saved = storage.save_checked(tx, expected_v).await?;
                    return Ok(SingleStepAdvance::Continue(Box::new(saved)));
                }
                Ok(SingleStepAdvance::EarlyReturn(
                    self.rollback_lifo(storage, tx).await?,
                ))
            }
        }
    }

    async fn rollback_lifo(
        &self,
        storage: &dyn TransactionStorage,
        mut tx: TransactionCheckpoint,
    ) -> Result<OrchestratorOutcome, EngineError> {
        let expected_v = tx.version;
        tx.flow_state = FlowState::Compensating;
        let mut tx = storage.save_checked(tx, expected_v).await?;
        let actions_rev: Vec<String> = tx.completed_order.iter().rev().cloned().collect();

        for action in actions_rev {
            let Some(step) = self.steps.iter().find(|s| s.policy().action == action) else {
                continue;
            };
            if step.policy().no_compensation {
                continue;
            }
            if let Some(cp) = tx.steps.get_mut(&action) {
                transition_state(&mut cp.state, StepState::Compensating)?;
            }
            let comp_input = tx
                .context
                .compensate_inputs
                .get(&action)
                .cloned()
                .unwrap_or(Value::Null);
            let outcome = compensate_with_retries(step.as_ref(), &comp_input, &tx.context).await;
            if let Some(cp) = tx.steps.get_mut(&action) {
                if let Err(err) = outcome {
                    tx.errors.push(format!("compensate({action}): {err}"));
                    transition_state(&mut cp.state, StepState::Failed)?;
                } else {
                    transition_state(&mut cp.state, StepState::Reverted)?;
                }
            }
        }

        tx.flow_state = FlowState::Reverted;
        let expected_v = tx.version;
        let saved = storage.save_checked(tx, expected_v).await?;
        Ok(OrchestratorOutcome::Reverted {
            transaction_id: saved.transaction_id,
            errors: saved.errors,
        })
    }
}

enum SingleStepAdvance {
    Continue(Box<TransactionCheckpoint>),
    EarlyReturn(OrchestratorOutcome),
}

fn existing_outcome_for(existing: &TransactionCheckpoint) -> Result<OrchestratorOutcome, EngineError> {
    match existing.flow_state {
        FlowState::Done => Ok(OrchestratorOutcome::Completed {
            transaction_id: existing.transaction_id.clone(),
            context: existing.context.clone(),
        }),
        FlowState::Reverted => Ok(OrchestratorOutcome::Reverted {
            transaction_id: existing.transaction_id.clone(),
            errors: existing.errors.clone(),
        }),
        FlowState::WaitingToCompensate | FlowState::Compensating => Err(EngineError::Conflict {
            message: "Transaction rollback already in progress".to_string(),
        }),
        FlowState::Failed => Err(EngineError::Conflict {
            message: "Transaction failed permanently".to_string(),
        }),
        FlowState::NotStarted => Err(EngineError::Conflict {
            message: "Transaction awaiting execution".to_string(),
        }),
        FlowState::Invoking => {
            if let Some(action) = existing.waiting_step.as_deref()
                && let Some(cp) = existing.steps.get(action)
                && cp.status == StepStatus::Waiting
            {
                return Ok(OrchestratorOutcome::WaitingAsync {
                    transaction_id: existing.transaction_id.clone(),
                    step_action: action.to_string(),
                    response_idempotency_key: existing.format_response_key(action, "invoke"),
                    state: cp.state,
                    status: cp.status,
                });
            }
            Err(EngineError::Conflict {
                message: "Transaction execution already in progress".to_string(),
            })
        }
    }
}

fn mark_skipped_failure(
    steps: &[Box<dyn WorkflowStep>],
    tx: &mut TransactionCheckpoint,
    failed_action: &str,
    target_action: &str,
) {
    let mut past_current = false;
    let mut reached_target = target_action == "*";
    for s in steps {
        let a = &s.policy().action;
        if a == failed_action {
            past_current = true;
            continue;
        }
        if !past_current {
            continue;
        }
        if !reached_target && a == target_action {
            reached_target = true;
            continue;
        }
        if (target_action == "*" || !reached_target)
            && let Some(skip_cp) = tx.steps.get_mut(a)
        {
            let _ = transition_state(&mut skip_cp.state, StepState::SkippedFailure);
        }
    }
}

fn ensure_step_checkpoint<'a>(
    steps: &'a mut HashMap<String, StepCheckpoint>,
    action: &str,
    now_ms: i64,
) -> &'a mut StepCheckpoint {
    let cp = steps.entry(action.to_string()).or_insert_with(|| StepCheckpoint {
        action: action.to_string(),
        state: StepState::NotStarted,
        status: StepStatus::Idle,
        attempts: 0,
        started_at_ms: None,
        deadline_at_ms: None,
        next_retry_at_ms: None,
    });
    if cp.started_at_ms.is_none() && now_ms > 0 {
        cp.started_at_ms = Some(now_ms);
    }
    cp
}

async fn invoke_with_retries(
    step: &dyn WorkflowStep,
    ctx: &WorkflowContext,
    max_retries: u32,
) -> (u32, Result<StepResponse, EngineError>) {
    let bounded = max_retries.min(MAX_SYNC_RETRIES);
    let mut attempt = 0_u32;
    loop {
        attempt += 1;
        match step.invoke(ctx).await {
            Ok(resp) => return (attempt, Ok(resp)),
            Err(err) if err.is_transient() && attempt <= bounded => continue,
            Err(err) => return (attempt, Err(err)),
        }
    }
}

async fn compensate_with_retries(
    step: &dyn WorkflowStep,
    comp_input: &Value,
    ctx: &WorkflowContext,
) -> Result<(), EngineError> {
    let mut attempt = 0_u32;
    loop {
        attempt += 1;
        match step.compensate(comp_input, ctx).await {
            Ok(()) => return Ok(()),
            Err(err) if err.is_transient() && attempt <= MAX_COMPENSATE_RETRIES => continue,
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::types::BoxLocal;
    use crate::workflow::policy::StepPolicy;
    use crate::workflow::storage::MemoryWorkflowStorage;
    use futures::executor::block_on;
    use serde_json::json;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct DummyStep {
        policy: StepPolicy,
        run_cond: bool,
        fail_perm: bool,
        await_ext: bool,
        log: Rc<RefCell<Vec<String>>>,
    }

    impl WorkflowStep for DummyStep {
        fn policy(&self) -> &StepPolicy {
            &self.policy
        }
        fn should_run(&self, _ctx: &WorkflowContext) -> bool {
            self.run_cond
        }
        fn invoke<'a>(&'a self, _ctx: &'a WorkflowContext) -> BoxLocal<'a, StepResponse> {
            Box::pin(async move {
                self.log.borrow_mut().push(format!("invoke:{}", self.policy.action));
                if self.fail_perm {
                    return Err(EngineError::Permanent("boom".to_string()));
                }
                Ok(StepResponse {
                    output: json!({ "step": self.policy.action }),
                    compensate_input: json!({ "undo": self.policy.action }),
                    await_external: self.await_ext,
                })
            })
        }
        fn compensate<'a>(
            &'a self,
            _comp_input: &'a Value,
            _ctx: &'a WorkflowContext,
        ) -> BoxLocal<'a, ()> {
            Box::pin(async move {
                self.log
                    .borrow_mut()
                    .push(format!("compensate:{}", self.policy.action));
                Ok(())
            })
        }
    }

    #[test]
    fn dag_unblocks_continue_on_failure_skips_when_false_and_compensates_lifo() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut wf = TransactionOrchestrator::new("checkout_flow");
        wf.add_step(Box::new(DummyStep {
            policy: StepPolicy::sync("reserve_stock"),
            run_cond: true,
            fail_perm: false,
            await_ext: false,
            log: log.clone(),
        }));
        wf.add_step(Box::new(DummyStep {
            policy: StepPolicy::sync("optional_fraud_ping")
                .with_depends_on(["reserve_stock"])
                .with_continue_on_permanent_failure(),
            run_cond: true,
            fail_perm: true,
            await_ext: false,
            log: log.clone(),
        }));
        wf.add_step(Box::new(DummyStep {
            policy: StepPolicy::sync("send_sms_when_false").with_depends_on(["optional_fraud_ping"]),
            run_cond: false,
            fail_perm: false,
            await_ext: false,
            log: log.clone(),
        }));
        wf.add_step(Box::new(DummyStep {
            policy: StepPolicy::async_wait("await_pg").with_depends_on(["send_sms_when_false"]),
            run_cond: true,
            fail_perm: false,
            await_ext: true,
            log: log.clone(),
        }));

        let store = MemoryWorkflowStorage::new();
        let shop = ShopId::new();
        let outcome = block_on(wf.begin_at(&store, &shop, "tx_1", json!({"cart":"01J"}), 1000))
            .expect("begin paused");
        let resp_key = match outcome {
            OrchestratorOutcome::WaitingAsync {
                response_idempotency_key,
                step_action,
                ..
            } => {
                assert_eq!(step_action, "await_pg");
                response_idempotency_key
            }
            other => panic!("expected WaitingAsync, got {other:?}"),
        };

        // Cross-tenant resume must fail with NotFound!
        assert!(matches!(
            block_on(wf.register_step_success_at(&store, &ShopId::new(), &resp_key, json!({"ok":true}), 1005)),
            Err(EngineError::NotFound { .. })
        ));

        // Same-tenant webhook failure triggers LIFO compensation on reserve_stock!
        let rev = block_on(wf.register_step_failure(&store, &shop, &resp_key, "pg declined"))
            .expect("rollback ok");
        assert!(matches!(rev, OrchestratorOutcome::Reverted { .. }));
        assert!(log.borrow().contains(&"compensate:reserve_stock".to_string()));
        assert!(!log.borrow().contains(&"invoke:send_sms_when_false".to_string()));
    }
}
