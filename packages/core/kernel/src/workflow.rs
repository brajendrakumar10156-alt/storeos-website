//! StoreOS V2 DAG Saga Orchestrator (`TransactionOrchestrator` + type-checked Rust FSMs).

pub mod fsm;
pub mod orchestrator;
pub mod policy;
pub mod storage;

pub use fsm::{transition_state, transition_status, FlowState, StepState, StepStatus};
pub use orchestrator::{OrchestratorOutcome, TransactionOrchestrator};
pub use policy::{
    StepPolicy, StepResponse, StoreWorkflow, StoreWorkflowDescriptor, StoreWorkflowRegistry,
    WorkflowContext, WorkflowStep,
};
pub use storage::{MemoryWorkflowStorage, StepCheckpoint, TransactionCheckpoint, TransactionStorage};
