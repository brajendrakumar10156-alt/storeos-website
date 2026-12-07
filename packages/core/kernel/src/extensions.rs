//! Deterministic sandbox extension hooks, workflow hooks, domain subscribers,
//! and declarative `StrategyRuleSet` rules (RTO COD Shield, Advance COD, Courier rules).

pub mod hooks;
pub mod strategy_rules;

pub use hooks::{
    CartLineSnapshot, CartSnapshot, CartValidationHook, CourierRateView, DeliveryCustomizationHook,
    DomainEventSubscriber, ExtensionRegistry, PaymentCustomizationHook, PaymentOptionView,
    ValidationIssue, WorkflowHookEvent, WorkflowHookHandler, WorkflowHookPhase,
};
pub use strategy_rules::{
    DeclarativeStrategyRule, StrategyAction, StrategyCondition, StrategyMatchMode,
    StrategyRuleKind, StrategyRuleSet,
};
