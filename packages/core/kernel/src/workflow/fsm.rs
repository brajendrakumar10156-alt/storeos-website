//! Compile-time checked workflow & step FSMs (`FlowState`, `StepState`, `StepStatus`).

use crate::types::EngineError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepState {
    Dormant,
    NotStarted,
    Invoking,
    Done,
    Failed,
    Timeout,
    Skipped,
    SkippedFailure,
    Compensating,
    Reverted,
}

impl StepState {
    /// Returns `true` when downstream DAG dependents may consider this step resolved.
    pub const fn resolves_dag_dependency(self, allow_failed: bool) -> bool {
        match self {
            Self::Done | Self::Skipped | Self::SkippedFailure => true,
            Self::Failed => allow_failed,
            Self::Dormant
            | Self::NotStarted
            | Self::Invoking
            | Self::Timeout
            | Self::Compensating
            | Self::Reverted => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepStatus {
    Idle,
    Waiting,
    Ok,
    TemporaryFailure,
    PermanentFailure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlowState {
    NotStarted,
    Invoking,
    WaitingToCompensate,
    Compensating,
    Done,
    Reverted,
    Failed,
}

pub fn transition_state(cur: &mut StepState, next: StepState) -> Result<(), EngineError> {
    if *cur == next {
        return Ok(());
    }
    let valid = matches!(
        (*cur, next),
        (StepState::Dormant, StepState::NotStarted)
            | (
                StepState::NotStarted,
                StepState::Invoking
                    | StepState::Compensating
                    | StepState::Failed
                    | StepState::Skipped
                    | StepState::SkippedFailure
            )
            | (
                StepState::Invoking,
                StepState::Failed | StepState::Done | StepState::Timeout | StepState::Skipped
            )
            | (StepState::Compensating, StepState::Reverted | StepState::Failed)
            | (StepState::Done, StepState::Compensating)
    );
    if !valid {
        return Err(EngineError::InvalidStateTransition {
            entity: "workflow_step_state",
            from: format!("{cur:?}"),
            to: format!("{next:?}"),
        });
    }
    *cur = next;
    Ok(())
}

pub fn transition_status(cur: &mut StepStatus, next: StepStatus) -> Result<(), EngineError> {
    if *cur == next {
        return Ok(());
    }
    let valid = matches!(
        (*cur, next),
        (
            StepStatus::Idle,
            StepStatus::Waiting
                | StepStatus::Ok
                | StepStatus::TemporaryFailure
                | StepStatus::PermanentFailure
        ) | (
            StepStatus::Waiting,
            StepStatus::Ok | StepStatus::TemporaryFailure | StepStatus::PermanentFailure
        ) | (
            StepStatus::TemporaryFailure,
            StepStatus::Idle | StepStatus::PermanentFailure
        ) | (StepStatus::PermanentFailure, StepStatus::Idle)
    );
    if !valid {
        return Err(EngineError::InvalidStateTransition {
            entity: "workflow_step_status",
            from: format!("{cur:?}"),
            to: format!("{next:?}"),
        });
    }
    *cur = next;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn step_fsm_rejects_illegal_jumps_and_unblocks_resolved_failed_deps() {
        let mut s = StepState::Done;
        assert!(transition_state(&mut s, StepState::Compensating).is_ok());
        assert!(matches!(
            transition_state(&mut s, StepState::Invoking),
            Err(EngineError::InvalidStateTransition { .. })
        ));
        assert!(StepState::Done.resolves_dag_dependency(false));
        assert!(StepState::Failed.resolves_dag_dependency(true));
        assert!(!StepState::Failed.resolves_dag_dependency(false));
    }
}
