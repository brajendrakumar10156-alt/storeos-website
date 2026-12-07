//! Fail-closed validators for pricing rules, monotonic volume ladders, margin floors,
//! discount caps, time windows, and unscoped storewide zero-discount list protection.

use crate::inputs::{
    CreatePriceListInput, CreatePriceListRuleInput, UpsertPriceInput, UpsertPriceRuleInput,
};
use crate::models::{FormulaMode, PriceDto, PriceListType, PriceRuleOperator};
use std::collections::{BTreeMap, HashSet};
use storeos_kernel::types::{CurrencyCode, EngineError, ProductId};
use storeos_mod_common::require_non_empty;

pub const MAX_VOLUME_BREAKS: usize = 10;
pub const MAX_PRICE_RULES_PER_ROW: usize = 32;
pub const OMNIBUS_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// Normalizes rule attributes safely (`region_id`, `customer_group_id`, `offer_id`, `attr.foo`).
pub fn normalize_rule_attribute(raw: &str) -> Result<String, EngineError> {
    let clean = require_non_empty(raw, "INVALID_RULE_ATTRIBUTE", "rule attribute", 64)?
        .to_ascii_lowercase();
    if clean.bytes().any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))) {
        return Err(EngineError::Validation {
            code: "INVALID_RULE_ATTRIBUTE",
            message: "Rule attribute may only contain [a-z0-9_.]".to_string(),
        });
    }
    Ok(clean)
}

pub fn validate_price_list_window(
    starts_at_ms: Option<i64>,
    ends_at_ms: Option<i64>,
) -> Result<(), EngineError> {
    if let (Some(start), Some(end)) = (starts_at_ms, ends_at_ms)
        && end <= start
    {
        return Err(EngineError::Validation {
            code: "INVALID_PRICE_LIST_WINDOW",
            message: "ends_at_ms must be strictly greater than starts_at_ms".to_string(),
        });
    }
    Ok(())
}

pub fn validate_quantity_bounds(
    min_qty: i64,
    max_qty: Option<i64>,
) -> Result<(i64, Option<i64>), EngineError> {
    if !(1..=1_000_000).contains(&min_qty) {
        return Err(EngineError::Validation {
            code: "INVALID_MIN_QUANTITY",
            message: "min_quantity must lie in 1..=1000000".to_string(),
        });
    }
    if let Some(max) = max_qty
        && (max < min_qty || max > 1_000_000)
    {
        return Err(EngineError::Validation {
            code: "INVALID_MAX_QUANTITY",
            message: "max_quantity must satisfy min_quantity <= max_quantity <= 1000000"
                .to_string(),
        });
    }
    Ok((min_qty, max_qty))
}

pub fn validate_price_rules_input(
    rules: &[UpsertPriceRuleInput],
) -> Result<Vec<UpsertPriceRuleInput>, EngineError> {
    if rules.len() > MAX_PRICE_RULES_PER_ROW {
        return Err(EngineError::Validation {
            code: "TOO_MANY_PRICE_RULES",
            message: format!("At most {MAX_PRICE_RULES_PER_ROW} rules allowed per price row"),
        });
    }
    let mut seen = HashSet::with_capacity(rules.len());
    let mut out = Vec::with_capacity(rules.len());
    for r in rules {
        let attr = normalize_rule_attribute(&r.attribute)?;
        let val = require_non_empty(&r.value, "INVALID_RULE_VALUE", "rule value", 256)?;
        if !seen.insert((attr.clone(), r.operator.as_str())) {
            return Err(EngineError::Validation {
                code: "DUPLICATE_PRICE_RULE",
                message: format!("Duplicate price rule on attribute '{attr}'"),
            });
        }
        if matches!(
            r.operator,
            PriceRuleOperator::Gt | PriceRuleOperator::Gte | PriceRuleOperator::Lt | PriceRuleOperator::Lte
        ) && rust_decimal::Decimal::from_str_exact(&val).is_err()
        {
            return Err(EngineError::Validation {
                code: "NON_NUMERIC_RANGE_RULE",
                message: format!("Range rule on '{attr}' requires numeric value, got '{val}'"),
            });
        }
        out.push(UpsertPriceRuleInput {
            attribute: attr,
            value: val,
            operator: r.operator,
            priority: r.priority,
        });
    }
    Ok(out)
}

pub fn validate_list_rules_input(
    rules: &[CreatePriceListRuleInput],
) -> Result<Vec<CreatePriceListRuleInput>, EngineError> {
    let mut seen = HashSet::with_capacity(rules.len());
    let mut out = Vec::with_capacity(rules.len());
    for r in rules {
        let attr = normalize_rule_attribute(&r.attribute)?;
        if !seen.insert(attr.clone()) {
            return Err(EngineError::Validation {
                code: "DUPLICATE_PRICE_LIST_RULE",
                message: format!("Duplicate price list rule on attribute '{attr}'"),
            });
        }
        let values = storeos_mod_common::dedup_clean_strings(&r.values);
        if values.is_empty() || values.len() > 250 {
            return Err(EngineError::Validation {
                code: "INVALID_PRICE_LIST_RULE_VALUES",
                message: format!("Price list rule '{attr}' must contain 1..=250 non-empty values"),
            });
        }
        out.push(CreatePriceListRuleInput {
            attribute: attr,
            values,
        });
    }
    Ok(out)
}

pub fn validate_margin_and_discount_bounds(
    input: &UpsertPriceInput,
    resolved_minor: i64,
) -> Result<(), EngineError> {
    if let Some(cmp) = input.compare_at_minor
        && cmp < 0
    {
        return Err(EngineError::Validation {
            code: "INVALID_COMPARE_AT_PRICE",
            message: "compare_at_minor cannot be negative".to_string(),
        });
    }
    if let Some(cost) = input.cost_minor
        && cost < 0
    {
        return Err(EngineError::Validation {
            code: "INVALID_COST_PRICE",
            message: "cost_minor cannot be negative".to_string(),
        });
    }
    if let (Some(min_m), Some(max_m)) = (input.min_margin_minor, input.max_margin_minor)
        && max_m < min_m
    {
        return Err(EngineError::Validation {
            code: "INVALID_MARGIN_BOUNDS",
            message: "max_margin_minor cannot be less than min_margin_minor".to_string(),
        });
    }
    if let Some(max_disc) = input.max_discount_bps
        && !(0..=10_000).contains(&max_disc)
    {
        return Err(EngineError::Validation {
            code: "INVALID_MAX_DISCOUNT_BPS",
            message: "max_discount_bps must lie in 0..=10000".to_string(),
        });
    }
    if input.enforce_cost_floor
        && matches!(input.formula_mode, FormulaMode::Fixed)
        && let Some(cost) = input.cost_minor
    {
        let required_floor = cost.saturating_add(input.min_margin_minor.unwrap_or(0));
        if resolved_minor < required_floor {
            return Err(EngineError::Validation {
                code: "PRICE_BELOW_COST_FLOOR",
                message: format!(
                    "Price {resolved_minor} breaks cost+margin floor {required_floor}"
                ),
            });
        }
    }
    Ok(())
}

/// Guards against accidentally activating an empty unscoped store-wide blanket sale or zero-discount list.
pub fn validate_price_list_assortment_safety(
    input: &CreatePriceListInput,
    product_ids: &[ProductId],
) -> Result<(), EngineError> {
    let has_scope = !input.rules.is_empty() || !product_ids.is_empty();
    if matches!(input.list_type, PriceListType::B2bAgreement) && input.rules.is_empty() {
        return Err(EngineError::Validation {
            code: "B2B_AGREEMENT_REQUIRES_SCOPE_RULES",
            message: "B2B agreement price list must scope at least one company, customer, or group rule".to_string(),
        });
    }
    if matches!(input.list_type, PriceListType::Sale) && !has_scope && input.starts_at_ms.is_none()
    {
        return Err(EngineError::Validation {
            code: "UNSCOPED_BLANKET_SALE_FORBIDDEN",
            message: "Unscoped blanket SALE list without rules, products, or schedule is forbidden".to_string(),
        });
    }
    Ok(())
}

/// Validates a set of price rows sharing a `PriceSet`: enforces max 10 volume breaks,
/// zero overlapping `[min, max]` quantity intervals for identical rule signatures,
/// and strict non-rising tiered pricing (`higher_qty_price <= lower_qty_price`) for `FIXED` rows.
pub fn validate_volume_ladder(prices: &[PriceDto]) -> Result<(), EngineError> {
    let mut buckets: BTreeMap<(CurrencyCode, String, String, String), Vec<&PriceDto>> =
        BTreeMap::new();
    for p in prices {
        let mut sig: Vec<String> = p
            .rules
            .iter()
            .map(|r| format!("{}:{}:{}", r.attribute, r.operator.as_str(), r.value))
            .collect();
        sig.sort();
        let list_key = p
            .price_list_id
            .as_ref()
            .map(|id| id.as_str().to_string())
            .unwrap_or_default();
        let seller_key = p
            .seller_id
            .as_ref()
            .map(|id| id.as_str().to_string())
            .unwrap_or_default();
        buckets
            .entry((p.currency_code, list_key, seller_key, sig.join("|")))
            .or_default()
            .push(p);
    }

    for ((currency, _, _, _), mut rows) in buckets {
        if rows.len() > MAX_VOLUME_BREAKS {
            return Err(EngineError::Validation {
                code: "MAX_VOLUME_BREAKS_EXCEEDED",
                message: format!(
                    "Currency '{currency}' tier ladder exceeds MAX_VOLUME_BREAKS ({MAX_VOLUME_BREAKS})"
                ),
            });
        }
        rows.sort_by_key(|p| (p.min_quantity, p.max_quantity.unwrap_or(i64::MAX)));
        for pair in rows.windows(2) {
            let (Some(prev), Some(next)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            let prev_max = prev.max_quantity.unwrap_or(i64::MAX);
            if next.min_quantity <= prev_max {
                return Err(EngineError::Validation {
                    code: "OVERLAPPING_QUANTITY_TIERS",
                    message: format!(
                        "Overlapping quantity tiers [{}, {:?}] and [{}, {:?}] in {currency}",
                        prev.min_quantity, prev.max_quantity, next.min_quantity, next.max_quantity
                    ),
                });
            }
            if matches!(prev.formula_mode, FormulaMode::Fixed)
                && matches!(next.formula_mode, FormulaMode::Fixed)
                && next.amount_minor > prev.amount_minor
            {
                return Err(EngineError::Validation {
                    code: "NON_MONOTONIC_VOLUME_LADDER",
                    message: format!(
                        "Tier min_qty={} unit {} exceeds prior tier min_qty={} unit {} in {currency}",
                        next.min_quantity, next.amount_minor, prev.min_quantity, prev.amount_minor
                    ),
                });
            }
        }
    }
    Ok(())
}
