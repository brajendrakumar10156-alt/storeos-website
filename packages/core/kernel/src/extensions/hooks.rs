//! Deterministic commerce extension hooks using fail-closed `RequestContext` and Zero-PCI
//! gateway-only `PaymentOptionView`.

use crate::events::DomainEvent;
use crate::extensions::strategy_rules::{DeclarativeStrategyRule, SharedStrategyRuleSet, StrategyRuleSet};
use crate::types::{CartId, EngineError, Paise, RequestContext, VariantId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartLineSnapshot {
    pub sku: String,
    pub variant_id: Option<VariantId>,
    pub qty: u32,
    pub unit_price: Paise,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartSnapshot {
    pub cart_id: CartId,
    pub subtotal: Paise,
    pub pincode: Option<String>,
    pub lines: Vec<CartLineSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub target: String,
    pub message: String,
}

/// Hosted-gateway or COD payment choice shown at checkout (zero card/bank fields allowed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentOptionView {
    pub id: String,
    pub label: String,
    pub is_cod: bool,
    pub advance_cod_min_pct: Option<u8>,
    pub fee: Paise,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CourierRateView {
    pub id: String,
    pub label: String,
    pub fee: Paise,
}

pub trait CartValidationHook {
    fn validate(&self, ctx: &RequestContext, cart: &CartSnapshot) -> Vec<ValidationIssue>;
}

pub trait PaymentCustomizationHook {
    fn transform_methods(
        &self,
        ctx: &RequestContext,
        cart: &CartSnapshot,
        rto_risk_score: u8,
        methods: &mut Vec<PaymentOptionView>,
    );
}

pub trait DeliveryCustomizationHook {
    fn transform_rates(
        &self,
        ctx: &RequestContext,
        cart: &CartSnapshot,
        rates: &mut Vec<CourierRateView>,
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkflowHookPhase {
    BeforeStep,
    AfterStep,
    OnCompensate,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowHookEvent {
    pub workflow_id: String,
    pub step_id: String,
    pub phase: WorkflowHookPhase,
    pub payload: Value,
}

pub trait WorkflowHookHandler {
    fn workflow_id(&self) -> &str;
    fn on_hook(&self, ctx: &RequestContext, event: &WorkflowHookEvent) -> Result<(), EngineError>;
}

pub trait DomainEventSubscriber {
    fn event_pattern(&self) -> &str;
    fn on_domain_event(
        &self,
        ctx: &RequestContext,
        event_name: &str,
        event: &DomainEvent,
    ) -> Result<(), EngineError>;
}

/// Deterministic ordered registry executing all active hooks & domain event subscribers.
#[derive(Default)]
pub struct ExtensionRegistry {
    pub cart_validators: Vec<Box<dyn CartValidationHook>>,
    pub payment_customizers: Vec<Box<dyn PaymentCustomizationHook>>,
    pub delivery_customizers: Vec<Box<dyn DeliveryCustomizationHook>>,
    pub workflow_hooks: Vec<Box<dyn WorkflowHookHandler>>,
    pub domain_subscribers: Vec<Box<dyn DomainEventSubscriber>>,
}

impl ExtensionRegistry {
    pub fn validate_cart(&self, ctx: &RequestContext, cart: &CartSnapshot) -> Vec<ValidationIssue> {
        self.cart_validators
            .iter()
            .flat_map(|hook| hook.validate(ctx, cart))
            .collect()
    }

    pub fn customize_payments(
        &self,
        ctx: &RequestContext,
        cart: &CartSnapshot,
        rto_risk_score: u8,
        methods: &mut Vec<PaymentOptionView>,
    ) {
        for hook in &self.payment_customizers {
            hook.transform_methods(ctx, cart, rto_risk_score, methods);
        }
    }

    pub fn customize_delivery(
        &self,
        ctx: &RequestContext,
        cart: &CartSnapshot,
        rates: &mut Vec<CourierRateView>,
    ) {
        for hook in &self.delivery_customizers {
            hook.transform_rates(ctx, cart, rates);
        }
    }

    pub fn dispatch_workflow_hook(
        &self,
        ctx: &RequestContext,
        event: &WorkflowHookEvent,
    ) -> Result<(), EngineError> {
        for hook in &self.workflow_hooks {
            let wid = hook.workflow_id();
            if wid == "*" || wid == event.workflow_id {
                hook.on_hook(ctx, event)?;
            }
        }
        Ok(())
    }

    pub fn dispatch_domain_subscribers(
        &self,
        ctx: &RequestContext,
        event_name: &str,
        event: &DomainEvent,
    ) -> Result<(), EngineError> {
        for sub in &self.domain_subscribers {
            let pat = sub.event_pattern();
            let matched = pat == "*"
                || pat == event_name
                || pat
                    .strip_suffix('*')
                    .is_some_and(|prefix| event_name.starts_with(prefix));
            if matched {
                sub.on_domain_event(ctx, event_name, event)?;
            }
        }
        Ok(())
    }

    pub fn from_strategy_rules(rules: Vec<DeclarativeStrategyRule>) -> Self {
        let mut reg = Self::default();
        if rules.is_empty() {
            return reg;
        }
        let shared = Rc::new(StrategyRuleSet::new(rules));
        reg.cart_validators
            .push(Box::new(SharedStrategyRuleSet(shared.clone())));
        reg.payment_customizers
            .push(Box::new(SharedStrategyRuleSet(shared.clone())));
        reg.delivery_customizers
            .push(Box::new(SharedStrategyRuleSet(shared)));
        reg
    }
}
