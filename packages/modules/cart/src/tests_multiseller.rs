//! Real SQLite tests for multi-seller split & sequential proportional credit allocation,
//! orphan shipping cleanup, B2B limits & formal quote export (`storeos-cart`).
#![allow(clippy::expect_used)]

use crate::engine_context_hash::{compute_cart_context_hash, sort_stock_lock_keys};
use crate::engine_splits::allocate_minor_proportionally;
use crate::inputs::{
    AddShippingMethodInput, ApplyCreditLineInput, CompleteCartValidationInput, UpdateCartInput,
    UpdateCartLineInput,
};
use crate::models::CreditLineKind;
use crate::models_ops::CheckoutReadinessStatus;
use crate::service::CartModuleService;
use crate::test_sqlite::{create_empty_guest_cart, owner_ctx, sample_line, setup_cart_db};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::{HashMap, HashSet};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, LocationId, SellerId, ShippingOptionId, ShippingProfileId,
};

#[test]
fn multiseller_split_proportional_credit_orphan_shipping_and_b2b_approval() {
    let (store, sink, shop) = setup_cart_db();
    let own = owner_ctx(shop.clone());
    let cust_id = CustomerId::new();
    let seller_a = SellerId::new();
    let seller_b = SellerId::new();
    let prof_a = ShippingProfileId::new();
    let prof_b = ShippingProfileId::new();
    let opt_a = ShippingOptionId::new();
    let opt_b = ShippingOptionId::new();

    let shares = allocate_minor_proportionally(100, &[1, 1, 1]).expect("proportional split");
    assert_eq!(shares, vec![34, 33, 33]);
    assert_eq!(shares.iter().sum::<i64>(), 100);

    let mut cart = create_empty_guest_cart(&store, &sink, &shop, "sess_ms_1", CurrencyCode::INR, 50_000);
    cart = block_on(CartModuleService::transfer_cart_customer(
        &store, &sink, &own, &cart.cart.id, &cust_id, None, None, 50_010,
    ))
    .expect("transfer");

    cart = block_on(CartModuleService::update_cart(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        UpdateCartInput {
            expected_version: cart.cart.version,
            po_number: Some(Some("PO-2026-009".to_string())),
            tax_identifier_kind: Some("GSTIN".to_string()),
            tax_identifier_value: Some("27AAPFU0939F1ZV".to_string()),
            ..Default::default()
        },
        &HashSet::new(),
        None,
        50_020,
    ))
    .expect("b2b meta");

    cart = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        cart.cart.version,
        None,
        vec![
            sample_line("SellerA Lamp", 1, 60_000, Some(seller_a.clone()), Some(prof_a.clone())),
            sample_line("SellerB Rug", 1, 30_000, Some(seller_b.clone()), Some(prof_b.clone())),
        ],
        50_030,
    ))
    .expect("add seller lines");

    cart = block_on(CartModuleService::add_shipping_method(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        AddShippingMethodInput {
            expected_cart_version: cart.cart.version,
            seller_id: Some(seller_a.clone()),
            shipping_option_id: Some(opt_a.clone()),
            shipping_profile_id: Some(prof_a.clone()),
            collection_point_id: None,
            external_shipping_method_id: None,
            name: "SellerA Express".to_string(),
            description: None,
            amount_minor: 10_000,
            is_tax_inclusive: false,
            data: Map::new(),
            metadata: Map::new(),
        },
        None,
        50_040,
    ))
    .expect("ship A");
    cart = block_on(CartModuleService::add_shipping_method(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        AddShippingMethodInput {
            expected_cart_version: cart.cart.version,
            seller_id: Some(seller_b),
            shipping_option_id: Some(opt_b.clone()),
            shipping_profile_id: Some(prof_b.clone()),
            collection_point_id: Some(LocationId::new()),
            external_shipping_method_id: None,
            name: "SellerB Pickup".to_string(),
            description: None,
            amount_minor: 0,
            is_tax_inclusive: false,
            data: Map::new(),
            metadata: Map::new(),
        },
        None,
        50_050,
    ))
    .expect("ship B");

    cart = block_on(CartModuleService::apply_credit_line(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        ApplyCreditLineInput {
            expected_cart_version: cart.cart.version,
            kind: CreditLineKind::GiftCard,
            reference: Some("gift_card".to_string()),
            reference_id: Some("gc_split_1".to_string()),
            code_or_label: "DIWALI500".to_string(),
            amount_minor: 50_000,
            metadata: Map::new(),
        },
        None,
        50_060,
    ))
    .expect("apply credit");
    assert_eq!(cart.totals.total_minor, 50_000);

    let mut seller_map = HashMap::new();
    seller_map.insert(opt_a, Some(seller_a.clone()));
    seller_map.insert(opt_b, Some(SellerId::new()));
    let seller_b_real = cart.items.get(1).expect("seller B item").seller_id.clone().expect("seller b id");
    seller_map.insert(
        cart.shipping_methods.get(1).expect("sm b").shipping_option_id.clone().expect("opt b"),
        Some(seller_b_real.clone()),
    );
    let mut orderable_sellers = HashSet::new();
    orderable_sellers.insert(seller_a.clone());
    orderable_sellers.insert(seller_b_real);
    let mut avail_profs = HashSet::new();
    avail_profs.insert(prof_a);
    avail_profs.insert(prof_b);

    let lock_keys = sort_stock_lock_keys(&cart.items, None);
    assert_eq!(lock_keys.len(), 2);
    assert!(lock_keys
        .windows(2)
        .all(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a < b)));

    let claim = block_on(CartModuleService::validate_and_claim_completion(
        &store,
        &own,
        CompleteCartValidationInput {
            cart_id: cart.cart.id.clone(),
            expected_version: cart.cart.version,
            expected_context_hash: Some(compute_cart_context_hash(&cart)),
            payment_covered_minor: 50_000,
            advance_prepaid_bps: None,
            is_cod_payment: false,
            allow_guest_checkout: false,
            available_shipping_profile_ids: avail_profs,
            shipping_option_seller_map: seller_map.clone(),
            orderable_seller_ids: orderable_sellers,
            cod_blocked_pins: HashSet::new(),
            b2b_min_order_total_minor: Some(10_000),
            b2b_max_order_total_minor: Some(500_000),
            company_single_order_limit_minor: Some(25_000),
            approval_threshold_minor: Some(40_000),
            require_b2b_approval_if_exceeded: true,
            idempotency_key: None,
        },
        None,
        50_070,
    ))
    .expect("readiness check");
    let report = claim.readiness.expect("report");
    assert_eq!(report.status, CheckoutReadinessStatus::PendingApproval);
    assert!(report.split_plan.is_split_checkout);
    assert_eq!(report.split_plan.seller_splits.len(), 2);
    let total_alloc_credit: i64 = report
        .split_plan
        .seller_splits
        .iter()
        .map(|s| s.allocated_credit_total_minor)
        .sum();
    assert_eq!(total_alloc_credit, 50_000);
    block_on(CartModuleService::release_completion_claim(
        &store, &own, &cart.cart.id, claim.lock_owner_token.as_deref(), 50_075,
    ))
    .expect("release");

    let quote = block_on(CartModuleService::export_b2b_quote_snapshot(
        &store, &own, &cart.cart.id, "QT-2026-001", 999_999, None,
    ))
    .expect("b2b quote");
    assert_eq!(quote.lines.len(), 2);
    assert_eq!(quote.po_number.as_deref(), Some("PO-2026-009"));

    let seller_b_line_id = cart.items.get(1).expect("seller B line").id.clone();
    let after_del = block_on(CartModuleService::update_or_remove_line_item(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        &seller_b_line_id,
        UpdateCartLineInput {
            expected_cart_version: cart.cart.version,
            quantity: 0,
            ..Default::default()
        },
        &seller_map,
        None,
        50_080,
    ))
    .expect("remove seller B item");
    assert_eq!(after_del.items.len(), 1);
    assert_eq!(after_del.shipping_methods.len(), 1);
    assert_eq!(
        after_del.shipping_methods.first().expect("remaining").seller_id,
        Some(seller_a)
    );
}
