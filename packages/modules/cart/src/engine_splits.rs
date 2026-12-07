//! Multi-seller shipping coverage, sequential weighted credit-line allocation,
//! payment coverage reconciliation, and B2B checkout readiness engine (`storeos-cart`).

use crate::engine_context_hash::compute_cart_context_hash;
use crate::engine_totals_cart::compute_cod_advance_split;
use crate::inputs::CompleteCartValidationInput;
use crate::models::{CartCreditLineDto, CartLineItemDto, CartShippingMethodDto, HydratedCartDto};
use crate::models_ops::{
    AllocatedSellerCreditLine, CheckoutReadinessReport, CheckoutReadinessStatus,
    MultiSellerSplitPlan, PaymentCoverageStatus, SellerSplitSummary,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use storeos_kernel::types::{CartLineItemId, EngineError, SellerId, ShippingOptionId};

/// Allocates a fixed `amount_minor` across positive `weights` proportionally in integer minor units,
/// distributing remainder minor units deterministically to largest remainders so sum == amount.
pub fn allocate_minor_proportionally(
    amount_minor: i64,
    weights: &[i64],
) -> Result<Vec<i64>, EngineError> {
    if weights.is_empty() {
        return Ok(Vec::new());
    }
    if amount_minor <= 0 {
        return Ok(vec![0; weights.len()]);
    }
    let pos_weights: Vec<i128> = weights.iter().map(|&w| i128::from(w.max(0))).collect();
    let sum_pos: i128 = pos_weights.iter().sum();
    let effective_weights: Vec<i128> = if sum_pos > 0 {
        pos_weights
    } else {
        vec![1_i128; weights.len()]
    };
    let effective_sum: i128 = effective_weights.iter().sum();
    if effective_sum <= 0 {
        return Ok(vec![0; weights.len()]);
    }

    let total_128 = i128::from(amount_minor);
    let mut shares = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(usize, i128)> = Vec::with_capacity(weights.len());
    let mut allocated_sum: i128 = 0;

    for (idx, &w) in effective_weights.iter().enumerate() {
        let num = total_128.checked_mul(w).ok_or(EngineError::MathOverflow)?;
        let floor_val = num / effective_sum;
        let rem_num = num % effective_sum;
        let floor_i64 = i64::try_from(floor_val).map_err(|_| EngineError::MathOverflow)?;
        shares.push(floor_i64);
        remainders.push((idx, rem_num));
        allocated_sum = allocated_sum
            .checked_add(floor_val)
            .ok_or(EngineError::MathOverflow)?;
    }

    remainders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut leftover = total_128 - allocated_sum;
    for (idx, _) in remainders {
        if leftover <= 0 {
            break;
        }
        if let Some(slot) = shares.get_mut(idx) {
            *slot = slot.checked_add(1).ok_or(EngineError::MathOverflow)?;
            leftover -= 1;
        }
    }
    Ok(shares)
}

/// Identifies shipping methods whose seller no longer has any line items requiring shipping in cart.
pub fn find_orphan_shipping_methods(
    items: &[CartLineItemDto],
    shipping_methods: &[CartShippingMethodDto],
    option_seller_map: &HashMap<ShippingOptionId, Option<SellerId>>,
) -> Vec<String> {
    let mut active_sellers: HashSet<Option<String>> = HashSet::new();
    for item in items {
        if item.requires_shipping {
            active_sellers.insert(item.seller_id.as_ref().map(|s| s.as_str().to_string()));
        }
    }
    if active_sellers.is_empty() {
        return shipping_methods
            .iter()
            .map(|sm| sm.id.as_str().to_string())
            .collect();
    }

    let mut orphans = Vec::new();
    for sm in shipping_methods {
        let resolved_seller = sm
            .seller_id
            .as_ref()
            .map(|s| s.as_str().to_string())
            .or_else(|| {
                sm.shipping_option_id
                    .as_ref()
                    .and_then(|oid| option_seller_map.get(oid))
                    .and_then(|opt_s| opt_s.as_ref().map(|s| s.as_str().to_string()))
            });
        if !active_sellers.contains(&resolved_seller) {
            orphans.push(sm.id.as_str().to_string());
        }
    }
    orphans
}

fn seller_group_key(seller_id: Option<&SellerId>) -> String {
    match seller_id {
        Some(s) => format!("seller:{}", s.as_str()),
        None => "platform".to_string(),
    }
}

/// Builds per-seller split checkout plan with deterministic sequential weighted credit allocation.
pub fn build_multi_seller_split_plan(
    hydrated: &HydratedCartDto,
    option_seller_map: &HashMap<ShippingOptionId, Option<SellerId>>,
) -> Result<MultiSellerSplitPlan, EngineError> {
    struct Accum {
        seller_id: Option<SellerId>,
        line_ids: Vec<CartLineItemId>,
        ship_ids: Vec<String>,
        item_total: i64,
        ship_total: i64,
        tax_total: i64,
        disc_total: i64,
    }

    let mut groups: BTreeMap<String, Accum> = BTreeMap::new();
    for item in &hydrated.items {
        let key = seller_group_key(item.seller_id.as_ref());
        let entry = groups.entry(key).or_insert_with(|| Accum {
            seller_id: item.seller_id.clone(),
            line_ids: Vec::new(),
            ship_ids: Vec::new(),
            item_total: 0,
            ship_total: 0,
            tax_total: 0,
            disc_total: 0,
        });
        entry.line_ids.push(item.id.clone());
        entry.item_total = entry
            .item_total
            .checked_add(item.totals.total_minor)
            .ok_or(EngineError::MathOverflow)?;
        entry.tax_total = entry
            .tax_total
            .checked_add(item.totals.tax_total_minor)
            .ok_or(EngineError::MathOverflow)?;
        entry.disc_total = entry
            .disc_total
            .checked_add(item.totals.discount_total_minor)
            .ok_or(EngineError::MathOverflow)?;
    }

    for sm in &hydrated.shipping_methods {
        let sid_resolved = sm.seller_id.clone().or_else(|| {
            sm.shipping_option_id
                .as_ref()
                .and_then(|oid| option_seller_map.get(oid))
                .cloned()
                .flatten()
        });
        let key = seller_group_key(sid_resolved.as_ref());
        let entry = groups.entry(key).or_insert_with(|| Accum {
            seller_id: sid_resolved,
            line_ids: Vec::new(),
            ship_ids: Vec::new(),
            item_total: 0,
            ship_total: 0,
            tax_total: 0,
            disc_total: 0,
        });
        entry.ship_ids.push(sm.id.as_str().to_string());
        entry.ship_total = entry
            .ship_total
            .checked_add(sm.totals.total_minor)
            .ok_or(EngineError::MathOverflow)?;
        entry.tax_total = entry
            .tax_total
            .checked_add(sm.totals.tax_total_minor)
            .ok_or(EngineError::MathOverflow)?;
        entry.disc_total = entry
            .disc_total
            .checked_add(sm.totals.discount_total_minor)
            .ok_or(EngineError::MathOverflow)?;
    }

    let keys: Vec<String> = groups.keys().cloned().collect();
    let mut remaining_totals: Vec<i64> = Vec::with_capacity(keys.len());
    let mut pre_credit_totals: Vec<i64> = Vec::with_capacity(keys.len());
    for k in &keys {
        if let Some(g) = groups.get(k) {
            let sub = g
                .item_total
                .checked_add(g.ship_total)
                .ok_or(EngineError::MathOverflow)?;
            remaining_totals.push(sub);
            pre_credit_totals.push(sub);
        }
    }

    let mut allocated_per_idx: Vec<Vec<AllocatedSellerCreditLine>> = vec![Vec::new(); keys.len()];
    for credit in &hydrated.credit_lines {
        let total_remaining: i64 = remaining_totals.iter().copied().sum();
        let allocatable = credit.amount_minor.min(total_remaining).max(0);
        if allocatable == 0 {
            continue;
        }
        let shares = allocate_minor_proportionally(allocatable, &remaining_totals)?;
        for (idx, &share) in shares.iter().enumerate() {
            if share <= 0 {
                continue;
            }
            if let Some(rem) = remaining_totals.get_mut(idx) {
                *rem = rem.saturating_sub(share);
            }
            if let (Some(bucket), Some(k)) = (allocated_per_idx.get_mut(idx), keys.get(idx))
                && let Some(g) = groups.get(k)
            {
                bucket.push(AllocatedSellerCreditLine {
                    seller_key: k.clone(),
                    seller_id: g.seller_id.clone(),
                    kind: credit.kind,
                    reference: credit.reference.clone(),
                    reference_id: credit.reference_id.clone(),
                    code_or_label: credit.code_or_label.clone(),
                    amount_minor: share,
                    source_credit_line_id: credit.id.as_str().to_string(),
                });
            }
        }
    }

    let mut seller_splits = Vec::with_capacity(keys.len());
    for (idx, k) in keys.into_iter().enumerate() {
        if let Some(g) = groups.remove(&k) {
            let allocs = allocated_per_idx.get(idx).cloned().unwrap_or_default();
            let credit_sum: i64 = allocs.iter().map(|a| a.amount_minor).sum();
            let pre_credit = pre_credit_totals.get(idx).copied().unwrap_or(0);
            let payable = pre_credit.saturating_sub(credit_sum);
            seller_splits.push(SellerSplitSummary {
                seller_key: k,
                seller_id: g.seller_id,
                line_item_ids: g.line_ids,
                shipping_method_ids: g.ship_ids,
                subtotal_before_credit_minor: pre_credit,
                item_total_minor: g.item_total,
                shipping_total_minor: g.ship_total,
                tax_total_minor: g.tax_total,
                discount_total_minor: g.disc_total,
                allocated_credits: allocs,
                allocated_credit_total_minor: credit_sum,
                payable_total_minor: payable,
            });
        }
    }

    Ok(MultiSellerSplitPlan {
        cart_id: hydrated.cart.id.clone(),
        is_split_checkout: seller_splits.len() > 1,
        seller_splits,
        totals: hydrated.totals.clone(),
    })
}

/// Evaluates structural, regional, payment, tax, and B2B readiness checks before completing checkout.
pub fn evaluate_checkout_readiness(
    hydrated: &HydratedCartDto,
    input: &CompleteCartValidationInput,
) -> Result<CheckoutReadinessReport, EngineError> {
    let mut blocking = Vec::new();
    let mut approvals = Vec::new();
    let context_hash = compute_cart_context_hash(hydrated);

    if hydrated.items.is_empty() {
        blocking.push("Cart has no line items".to_string());
    }
    if hydrated.cart.customer_id.is_none() && !input.allow_guest_checkout {
        blocking.push("Guest checkout is disabled; customer authentication required".to_string());
    }
    if let Some(ref expected_hash) = input.expected_context_hash
        && expected_hash != &context_hash
    {
        blocking.push("CART_CONTEXT_HASH_MISMATCH: Cart contents changed since checkout review".to_string());
    }

    for item in &hydrated.items {
        if let Some(ref sid) = item.seller_id
            && !input.orderable_seller_ids.is_empty()
            && !input.orderable_seller_ids.contains(sid)
        {
            blocking.push(format!("Seller '{}' is suspended or unavailable for checkout", sid));
        }
    }

    let items_need_ship = hydrated.items.iter().any(|i| i.requires_shipping);
    if items_need_ship {
        if hydrated.shipping_address.is_none() {
            blocking.push("Shipping address is required for shippable items".to_string());
        }
        if hydrated.shipping_methods.is_empty() {
            blocking.push("Shipping method must be selected for shippable items".to_string());
        }
        let orphans = find_orphan_shipping_methods(
            &hydrated.items,
            &hydrated.shipping_methods,
            &input.shipping_option_seller_map,
        );
        if !orphans.is_empty() {
            blocking.push(format!("Orphan shipping methods present: {}", orphans.join(",")));
        }

        if !input.available_shipping_profile_ids.is_empty() {
            for item in &hydrated.items {
                if item.requires_shipping
                    && let Some(ref prof_id) = item.shipping_profile_id
                    && !input.available_shipping_profile_ids.contains(prof_id)
                {
                    blocking.push(format!(
                        "Shipping profile '{}' on item '{}' is not covered by selected shipping methods",
                        prof_id, item.title
                    ));
                }
            }
        }
    }

    let payable = hydrated.totals.total_minor;
    let (advance_req, cod_rem) =
        compute_cod_advance_split(payable, input.is_cod_payment, input.advance_prepaid_bps)?;
    let covered = input.payment_covered_minor.max(0);

    let coverage = if payable <= 0 && !hydrated.items.is_empty() {
        PaymentCoverageStatus::Full
    } else if covered == 0 {
        PaymentCoverageStatus::None
    } else if covered < payable {
        PaymentCoverageStatus::Partial
    } else if covered == payable {
        PaymentCoverageStatus::Full
    } else {
        PaymentCoverageStatus::Overcharged
    };

    if input.is_cod_payment {
        if advance_req > 0 && covered < advance_req {
            blocking.push(format!(
                "PAYMENT_TOTAL_MISMATCH: Advance COD requires {advance_req} minor, covered {covered}"
            ));
        }
    } else if payable > 0 && covered < payable {
        blocking.push(format!(
            "PAYMENT_TOTAL_MISMATCH: Prepaid checkout requires {payable} minor, covered {covered}"
        ));
    }

    if let Some(min_b2b) = input.b2b_min_order_total_minor
        && payable < min_b2b
    {
        blocking.push(format!("B2B_MIN_ORDER_NOT_MET: Total {payable} below {min_b2b}"));
    }
    if let Some(max_b2b) = input.b2b_max_order_total_minor
        && payable > max_b2b
    {
        blocking.push(format!("B2B_MAX_ORDER_EXCEEDED: Total {payable} exceeds {max_b2b}"));
    }
    if let Some(limit) = input.company_single_order_limit_minor
        && payable > limit
    {
        if input.require_b2b_approval_if_exceeded {
            approvals.push(format!(
                "Order total {payable} exceeds single-order limit {limit}"
            ));
        } else {
            blocking.push(format!("SINGLE_ORDER_LIMIT_EXCEEDED: {payable} > {limit}"));
        }
    }
    if let Some(thresh) = input.approval_threshold_minor
        && payable > thresh
    {
        approvals.push(format!(
            "Order total {payable} requires approver sign-off above {thresh}"
        ));
    }

    let split_plan = build_multi_seller_split_plan(hydrated, &input.shipping_option_seller_map)?;
    let requires_approval = !approvals.is_empty();
    let status = if !blocking.is_empty() {
        CheckoutReadinessStatus::Blocked
    } else if requires_approval {
        CheckoutReadinessStatus::PendingApproval
    } else {
        CheckoutReadinessStatus::Ready
    };

    let _unused: Option<&CartCreditLineDto> = None;

    Ok(CheckoutReadinessReport {
        cart_id: hydrated.cart.id.clone(),
        status,
        payment_coverage_status: coverage,
        payable_total_minor: payable,
        payment_covered_minor: covered,
        advance_required_minor: advance_req,
        cod_remaining_minor: cod_rem,
        requires_b2b_approval: requires_approval,
        approval_reasons: approvals,
        blocking_issues: blocking,
        context_hash_sha256: context_hash,
        split_plan,
    })
}
