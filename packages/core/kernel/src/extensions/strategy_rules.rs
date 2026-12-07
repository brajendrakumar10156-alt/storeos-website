//! Zero-deploy declarative tenant strategy rules (Cart validation, Anti-RTO COD suppression,
//! Advance COD split threshold, and Indian courier rate customization).

use crate::extensions::hooks::{
    CartSnapshot, CartValidationHook, CourierRateView, DeliveryCustomizationHook,
    PaymentCustomizationHook, PaymentOptionView, ValidationIssue,
};
use crate::types::{Paise, RequestContext};
use serde::{Deserialize, Serialize};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StrategyRuleKind {
    CartValidation,
    PaymentCustomization,
    DeliveryCustomization,
}

impl StrategyRuleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CartValidation => "CART_VALIDATION",
            Self::PaymentCustomization => "PAYMENT_CUSTOMIZATION",
            Self::DeliveryCustomization => "DELIVERY_CUSTOMIZATION",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StrategyMatchMode {
    #[default]
    All,
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StrategyCondition {
    SubtotalGtePaise { amount: i64 },
    SubtotalLtePaise { amount: i64 },
    TotalQtyGte { min_qty: u32 },
    PincodePrefixIn { prefixes: Vec<String> },
    HasSku { sku: String },
    RtoScoreGte { min_score: u8 },
}

impl StrategyCondition {
    pub fn matches(&self, cart: &CartSnapshot, rto_risk_score: u8) -> bool {
        match self {
            Self::SubtotalGtePaise { amount } => cart.subtotal.0 >= *amount,
            Self::SubtotalLtePaise { amount } => cart.subtotal.0 <= *amount,
            Self::TotalQtyGte { min_qty } => {
                cart.lines.iter().map(|l| u64::from(l.qty)).sum::<u64>() >= u64::from(*min_qty)
            }
            Self::PincodePrefixIn { prefixes } => cart
                .pincode
                .as_deref()
                .map(str::trim)
                .is_some_and(|pin| {
                    prefixes
                        .iter()
                        .any(|p| !p.trim().is_empty() && pin.starts_with(p.trim()))
                }),
            Self::HasSku { sku } => {
                let target = sku.trim();
                !target.is_empty()
                    && cart
                        .lines
                        .iter()
                        .any(|l| l.sku.trim().eq_ignore_ascii_case(target))
            }
            Self::RtoScoreGte { min_score } => rto_risk_score >= *min_score,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StrategyAction {
    BlockCheckout { target: String, message: String },
    SuppressCod,
    RequireAdvanceCodPct { min_pct: u8 },
    SurchargeCodPaise { fee_paise: i64 },
    HideMethodId { method_id: String },
    HideCourierId { courier_id: String },
    AdjustCourierFeePaise { courier_id: Option<String>, delta_paise: i64 },
    FreeCourierId { courier_id: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclarativeStrategyRule {
    pub id: String,
    pub name: String,
    pub kind: StrategyRuleKind,
    #[serde(default = "default_rule_priority")]
    pub priority: i32,
    #[serde(default = "default_rule_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub match_mode: StrategyMatchMode,
    #[serde(default)]
    pub conditions: Vec<StrategyCondition>,
    pub action: StrategyAction,
}

fn default_rule_priority() -> i32 {
    100
}

fn default_rule_enabled() -> bool {
    true
}

impl DeclarativeStrategyRule {
    pub fn evaluates_true(&self, cart: &CartSnapshot, rto_risk_score: u8) -> bool {
        if !self.enabled {
            return false;
        }
        if self.conditions.is_empty() {
            return true;
        }
        match self.match_mode {
            StrategyMatchMode::All => self
                .conditions
                .iter()
                .all(|c| c.matches(cart, rto_risk_score)),
            StrategyMatchMode::Any => self
                .conditions
                .iter()
                .any(|c| c.matches(cart, rto_risk_score)),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct StrategyRuleSet {
    rules: Vec<DeclarativeStrategyRule>,
}

impl StrategyRuleSet {
    pub fn new(mut rules: Vec<DeclarativeStrategyRule>) -> Self {
        rules.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
        Self { rules }
    }
}

pub(crate) struct SharedStrategyRuleSet(pub(crate) Rc<StrategyRuleSet>);

impl CartValidationHook for SharedStrategyRuleSet {
    fn validate(&self, _ctx: &RequestContext, cart: &CartSnapshot) -> Vec<ValidationIssue> {
        let mut issues = Vec::new();
        for rule in &self.0.rules {
            if rule.kind == StrategyRuleKind::CartValidation
                && rule.evaluates_true(cart, 0)
                && let StrategyAction::BlockCheckout { target, message } = &rule.action
            {
                issues.push(ValidationIssue {
                    target: target.clone(),
                    message: message.clone(),
                });
            }
        }
        issues
    }
}

impl PaymentCustomizationHook for SharedStrategyRuleSet {
    fn transform_methods(
        &self,
        _ctx: &RequestContext,
        cart: &CartSnapshot,
        rto_risk_score: u8,
        methods: &mut Vec<PaymentOptionView>,
    ) {
        for rule in &self.0.rules {
            if rule.kind != StrategyRuleKind::PaymentCustomization
                || !rule.evaluates_true(cart, rto_risk_score)
            {
                continue;
            }
            match &rule.action {
                StrategyAction::SuppressCod => methods.retain(|m| !m.is_cod),
                StrategyAction::RequireAdvanceCodPct { min_pct } => {
                    let clamped = (*min_pct).clamp(1, 100);
                    for m in methods.iter_mut().filter(|m| m.is_cod) {
                        let next = m.advance_cod_min_pct.map_or(clamped, |p| p.max(clamped));
                        m.advance_cod_min_pct = Some(next);
                    }
                }
                StrategyAction::SurchargeCodPaise { fee_paise } => {
                    let add = (*fee_paise).max(0);
                    for m in methods.iter_mut().filter(|m| m.is_cod) {
                        m.fee = Paise(m.fee.0.saturating_add(add));
                    }
                }
                StrategyAction::HideMethodId { method_id } => {
                    let target = method_id.trim();
                    methods.retain(|m| !m.id.eq_ignore_ascii_case(target));
                }
                _ => {}
            }
        }
    }
}

impl DeliveryCustomizationHook for SharedStrategyRuleSet {
    fn transform_rates(
        &self,
        _ctx: &RequestContext,
        cart: &CartSnapshot,
        rates: &mut Vec<CourierRateView>,
    ) {
        for rule in &self.0.rules {
            if rule.kind != StrategyRuleKind::DeliveryCustomization
                || !rule.evaluates_true(cart, 0)
            {
                continue;
            }
            match &rule.action {
                StrategyAction::HideCourierId { courier_id } => {
                    let target = courier_id.trim();
                    rates.retain(|r| !r.id.eq_ignore_ascii_case(target));
                }
                StrategyAction::AdjustCourierFeePaise {
                    courier_id,
                    delta_paise,
                } => {
                    for r in rates.iter_mut() {
                        let apply = courier_id
                            .as_deref()
                            .is_none_or(|cid| r.id.eq_ignore_ascii_case(cid.trim()));
                        if apply {
                            r.fee = Paise(r.fee.0.saturating_add(*delta_paise).max(0));
                        }
                    }
                }
                StrategyAction::FreeCourierId { courier_id } => {
                    for r in rates.iter_mut() {
                        let apply = courier_id
                            .as_deref()
                            .is_none_or(|cid| r.id.eq_ignore_ascii_case(cid.trim()));
                        if apply {
                            r.fee = Paise::ZERO;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::extensions::hooks::{CartLineSnapshot, ExtensionRegistry};
    use crate::types::{
        Actor, CartId, CurrencyCode, PublishableKeyId, ShopId, SubscriptionState,
    };

    #[test]
    fn high_rto_triggers_advance_cod_or_cod_suppression() {
        let shop = ShopId::new();
        let ctx = RequestContext::try_new(
            shop.clone(),
            Actor::PublishableStorefront {
                key_id: PublishableKeyId::new(),
                shop_id: shop,
                customer_id: None,
                sales_channel_id: None,
                origin: "https://shop.in".to_string(),
            },
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("ctx");

        let cart = CartSnapshot {
            cart_id: CartId::new(),
            subtotal: Paise(150_000),
            pincode: Some("400001".to_string()),
            lines: vec![CartLineSnapshot {
                sku: "SKU-1".to_string(),
                variant_id: None,
                qty: 2,
                unit_price: Paise(75_000),
            }],
        };

        let rules = vec![
            DeclarativeStrategyRule {
                id: "r1".to_string(),
                name: "Advance COD for medium-high RTO".to_string(),
                kind: StrategyRuleKind::PaymentCustomization,
                priority: 10,
                enabled: true,
                match_mode: StrategyMatchMode::All,
                conditions: vec![StrategyCondition::RtoScoreGte { min_score: 65 }],
                action: StrategyAction::RequireAdvanceCodPct { min_pct: 20 },
            },
            DeclarativeStrategyRule {
                id: "r2".to_string(),
                name: "Suppress COD above 85 RTO".to_string(),
                kind: StrategyRuleKind::PaymentCustomization,
                priority: 20,
                enabled: true,
                match_mode: StrategyMatchMode::All,
                conditions: vec![StrategyCondition::RtoScoreGte { min_score: 85 }],
                action: StrategyAction::SuppressCod,
            },
        ];

        let reg = ExtensionRegistry::from_strategy_rules(rules);
        let base_methods = vec![
            PaymentOptionView {
                id: "razorpay_upi".to_string(),
                label: "UPI / Hosted PG".to_string(),
                is_cod: false,
                advance_cod_min_pct: None,
                fee: Paise::ZERO,
            },
            PaymentOptionView {
                id: "cod".to_string(),
                label: "Cash on Delivery".to_string(),
                is_cod: true,
                advance_cod_min_pct: None,
                fee: Paise(4_900),
            },
        ];

        let mut med_rto = base_methods.clone();
        reg.customize_payments(&ctx, &cart, 70, &mut med_rto);
        assert_eq!(med_rto.len(), 2);
        assert_eq!(med_rto.get(1).expect("cod").advance_cod_min_pct, Some(20));

        let mut high_rto = base_methods;
        reg.customize_payments(&ctx, &cart, 90, &mut high_rto);
        assert_eq!(high_rto.len(), 1);
        assert!(!high_rto.first().expect("only pg").is_cod);
    }
}
