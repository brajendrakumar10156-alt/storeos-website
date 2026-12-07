//! Real SQLite tests for session logout release, currency/checksum cart merge,
//! ContextHasher integrity, payment coverage guard, Advance COD pincode gate & OCC concurrency races.
#![allow(clippy::expect_used)]

use crate::engine_context_hash::compute_cart_context_hash;
use crate::inputs::{
    AddShippingMethodInput, CompleteCartValidationInput, CreateCartInput, MergeCartsInput,
};
use crate::models::CartStatus;
use crate::service::CartModuleService;
use crate::test_sqlite::{
    create_empty_guest_cart, owner_ctx, sample_in_address, sample_line, setup_cart_db,
    storefront_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore,
};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, OrderId, ShopId, VariantId};

#[test]
fn guest_merge_custom_checksum_currency_guard_and_logout_session_isolation() {
    let (store, sink, shop) = setup_cart_db();
    let cust_id = CustomerId::new();
    let cust_ctx = storefront_ctx(shop.clone(), Some(cust_id.clone()));
    let guest_ctx = storefront_ctx(shop.clone(), None);
    let own = owner_ctx(shop.clone());

    let shared_variant = VariantId::new();
    let guest_tok = "sess_guest_merge_1";
    let mut l_plain = sample_line("Kurta", 2, 30_000, None, None);
    l_plain.variant_id = Some(shared_variant.clone());

    let mut l_gift_wrap = sample_line("Kurta", 1, 30_000, None, None);
    l_gift_wrap.variant_id = Some(shared_variant.clone());
    l_gift_wrap.line_checksum_seed = Some("gift-wrap-red".to_string());

    let guest_cart = block_on(CartModuleService::create_cart(
        &store,
        &sink,
        &guest_ctx,
        CreateCartInput {
            store_id: None,
            sales_channel_id: None,
            region_id: None,
            customer_id: None,
            company_id: None,
            preferred_stock_location_id: None,
            session_token: guest_tok.to_string(),
            email: None,
            currency_code: CurrencyCode::INR,
            locale: None,
            shipping_pincode: None,
            use_shipping_as_billing: false,
            shipping_address: None,
            billing_address: None,
            free_shipping_threshold_minor: None,
            ttl_ms: 86_400_000,
            idempotency_key: Some("idem-create-merge-1".to_string()),
            metadata: Map::new(),
            items: vec![l_plain, l_gift_wrap],
        },
        &HashSet::new(),
        30_000,
    ))
    .expect("guest cart");

    // Idempotent retry returns exact same cart
    let replay_cart = block_on(CartModuleService::create_cart(
        &store,
        &sink,
        &guest_ctx,
        CreateCartInput {
            store_id: None,
            sales_channel_id: None,
            region_id: None,
            customer_id: None,
            company_id: None,
            preferred_stock_location_id: None,
            session_token: guest_tok.to_string(),
            email: None,
            currency_code: CurrencyCode::INR,
            locale: None,
            shipping_pincode: None,
            use_shipping_as_billing: false,
            shipping_address: None,
            billing_address: None,
            free_shipping_threshold_minor: None,
            ttl_ms: 86_400_000,
            idempotency_key: Some("idem-create-merge-1".to_string()),
            metadata: Map::new(),
            items: vec![sample_line("Kurta", 2, 30_000, None, None), sample_line("X", 1, 30_000, None, None)],
        },
        &HashSet::new(),
        30_010,
    ))
    .expect("idempotent replay");
    assert_eq!(replay_cart.cart.id, guest_cart.cart.id);

    // Existing customer cart with matching shared_variant (qty 3, max_purchase 4) + plain checksum
    let mut c_line = sample_line("Kurta", 3, 30_000, None, None);
    c_line.variant_id = Some(shared_variant);
    c_line.max_purchase = Some(4);
    let cust_cart = block_on(CartModuleService::create_cart(
        &store,
        &sink,
        &cust_ctx,
        CreateCartInput {
            store_id: None,
            sales_channel_id: None,
            region_id: None,
            customer_id: Some(cust_id.clone()),
            company_id: None,
            preferred_stock_location_id: None,
            session_token: "sess_cust_owned_1".to_string(),
            email: Some("cust@in.co".to_string()),
            currency_code: CurrencyCode::INR,
            locale: None,
            shipping_pincode: None,
            use_shipping_as_billing: true,
            shipping_address: Some(sample_in_address("400001")),
            billing_address: None,
            free_shipping_threshold_minor: None,
            ttl_ms: 86_400_000,
            idempotency_key: None,
            metadata: Map::new(),
            items: vec![c_line],
        },
        &HashSet::new(),
        30_020,
    ))
    .expect("cust cart");

    let merged = block_on(CartModuleService::merge_guest_cart_into_customer(
        &store,
        &sink,
        &cust_ctx,
        &cust_id,
        MergeCartsInput {
            source_guest_cart_id: guest_cart.cart.id.clone(),
            guest_session_token: guest_tok.to_string(),
            target_customer_cart_id: Some(cust_cart.cart.id.clone()),
            cap_to_max_purchase: true,
        },
        30_030,
    ))
    .expect("merge guest into customer");

    // Plain Kurta capped at max_purchase=4, while gift-wrapped Kurta remains separate (qty=1) -> 2 distinct lines, 5 items
    assert_eq!(merged.items.len(), 2);
    assert_eq!(merged.totals.item_count, 5);
    let archived_guest = block_on(CartModuleService::retrieve_cart(&store, &own, &guest_cart.cart.id, None))
        .expect("read archived");
    assert_eq!(archived_guest.cart.status, CartStatus::Merged);

    // Guest cart with StoreCredit / GiftCard credit lines preserves non-conflicting credits across merge
    let guest_cred = create_empty_guest_cart(&store, &sink, &shop, "sess_guest_cred", CurrencyCode::INR, 30_035);
    let guest_cred = block_on(CartModuleService::add_line_items(
        &store, &sink, &guest_ctx, &guest_cred.cart.id, guest_cred.cart.version, Some("sess_guest_cred"),
        vec![sample_line("Dupatta", 1, 20_000, None, None)], 30_036,
    )).expect("add dupatta");
    let guest_cred = block_on(CartModuleService::apply_credit_line(
        &store, &sink, &own, &guest_cred.cart.id,
        crate::inputs::ApplyCreditLineInput {
            expected_cart_version: guest_cred.cart.version,
            kind: crate::models::CreditLineKind::GiftCard,
            reference: Some("GC-1234".to_string()),
            reference_id: Some("gc_01TESTMERGE".to_string()),
            code_or_label: "GC-1234".to_string(),
            amount_minor: 5_000,
            metadata: Map::new(),
        },
        None, 30_037,
    )).expect("apply gc on guest cart");
    assert_eq!(guest_cred.credit_lines.len(), 1);
    let merged_cred = block_on(CartModuleService::merge_guest_cart_into_customer(
        &store, &sink, &cust_ctx, &cust_id,
        MergeCartsInput {
            source_guest_cart_id: guest_cred.cart.id,
            guest_session_token: "sess_guest_cred".to_string(),
            target_customer_cart_id: Some(merged.cart.id.clone()),
            cap_to_max_purchase: true,
        },
        30_038,
    )).expect("merge guest credit cart");
    assert_eq!(merged_cred.credit_lines.len(), 1);
    assert_eq!(merged_cred.totals.gift_card_total_minor, 5_000);
    let merged = merged_cred;

    // Cross-currency merge fails cleanly
    let usd_guest = create_empty_guest_cart(&store, &sink, &shop, "sess_usd_g", CurrencyCode::USD, 30_040);
    let err_curr = block_on(CartModuleService::merge_guest_cart_into_customer(
        &store,
        &sink,
        &cust_ctx,
        &cust_id,
        MergeCartsInput {
            source_guest_cart_id: usd_guest.cart.id.clone(),
            guest_session_token: "sess_usd_g".to_string(),
            target_customer_cart_id: Some(merged.cart.id.clone()),
            cap_to_max_purchase: false,
        },
        30_050,
    ))
    .expect_err("expected error");
    assert!(matches!(err_curr, EngineError::Validation { code: "CART_MERGE_CURRENCY_MISMATCH", .. }));

    // Logout session detach blocks subsequent access via stale session token for anonymous caller
    block_on(CartModuleService::release_cart_session(
        &store,
        &cust_ctx,
        &merged.cart.id,
        merged.cart.version,
        None,
        30_060,
    ))
    .expect("release session");
    let anon_err = block_on(CartModuleService::retrieve_cart(
        &store,
        &guest_ctx,
        &merged.cart.id,
        Some("sess_cust_owned_1"),
    ))
    .expect_err("expected error");
    assert!(matches!(anon_err, EngineError::Forbidden { .. }));
}

#[test]
fn context_hash_payment_coverage_cod_pincode_and_occ_completion_race() {
    let base = SqliteTestStore::new();
    block_on(CartModuleService::apply_migrations(&base, 1_000)).expect("migrations");
    let store = RaceSqlStore::new(base);
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let own = owner_ctx(shop.clone());
    let cust_id = CustomerId::new();
    let cust_ctx = storefront_ctx(shop.clone(), Some(cust_id.clone()));

    let mut cart = create_empty_guest_cart(&store, &sink, &shop, "sess_race_1", CurrencyCode::INR, 40_000);
    cart = block_on(CartModuleService::transfer_cart_customer(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        &cust_id,
        None,
        None,
        40_010,
    ))
    .expect("assign cust");
    cart = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &cust_ctx,
        &cart.cart.id,
        cart.cart.version,
        None,
        vec![sample_line("Jacket", 1, 100_000, None, None)],
        40_020,
    ))
    .expect("add jacket");
    cart = block_on(CartModuleService::add_shipping_method(
        &store,
        &sink,
        &cust_ctx,
        &cart.cart.id,
        AddShippingMethodInput {
            expected_cart_version: cart.cart.version,
            seller_id: None,
            shipping_option_id: None,
            shipping_profile_id: None,
            collection_point_id: None,
            external_shipping_method_id: None,
            name: "Surface".to_string(),
            description: None,
            amount_minor: 5_000,
            is_tax_inclusive: false,
            data: Map::new(),
            metadata: Map::new(),
        },
        None,
        40_030,
    ))
    .expect("add shipping");

    let valid_hash = compute_cart_context_hash(&cart);
    let base_complete_in = |hash: &str, paid: i64, cod: bool, blocked: HashSet<String>| CompleteCartValidationInput {
        cart_id: cart.cart.id.clone(),
        expected_version: cart.cart.version,
        expected_context_hash: Some(hash.to_string()),
        payment_covered_minor: paid,
        advance_prepaid_bps: Some(1_000),
        is_cod_payment: cod,
        allow_guest_checkout: false,
        available_shipping_profile_ids: HashSet::new(),
        shipping_option_seller_map: HashMap::new(),
        orderable_seller_ids: HashSet::new(),
        cod_blocked_pins: blocked,
        b2b_min_order_total_minor: None,
        b2b_max_order_total_minor: None,
        company_single_order_limit_minor: None,
        approval_threshold_minor: None,
        require_b2b_approval_if_exceeded: false,
        idempotency_key: None,
    };

    // Stale context hash rejected cleanly
    let err_hash = block_on(CartModuleService::validate_and_claim_completion(
        &store,
        &cust_ctx,
        base_complete_in("stale-hash", 105_000, false, HashSet::new()),
        None,
        40_040,
    ))
    .expect_err("expected error");
    assert!(matches!(err_hash, EngineError::Validation { code: "CHECKOUT_NOT_READY", .. }));

    // Underpaid payment collection fails with PAYMENT_TOTAL_MISMATCH
    let err_underpaid = block_on(CartModuleService::validate_and_claim_completion(
        &store,
        &cust_ctx,
        base_complete_in(&valid_hash, 50_000, false, HashSet::new()),
        None,
        40_050,
    ))
    .expect_err("expected error");
    assert!(err_underpaid.to_string().contains("PAYMENT_TOTAL_MISMATCH"));

    // COD at blocked pincode fails cleanly
    let mut blocked_pins = HashSet::new();
    blocked_pins.insert("400001".to_string());
    let err_cod = block_on(CartModuleService::validate_and_claim_completion(
        &store,
        &cust_ctx,
        base_complete_in(&valid_hash, 10_500, true, blocked_pins),
        None,
        40_060,
    ))
    .expect_err("expected error");
    assert!(matches!(err_cod, EngineError::Validation { code: "COD_NOT_ALLOWED_AT_PINCODE", .. }));

    // Claim passes, then release works cleanly, then re-claim succeeds
    let claim1 = block_on(CartModuleService::validate_and_claim_completion(
        &store,
        &cust_ctx,
        base_complete_in(&valid_hash, 105_000, false, HashSet::new()),
        None,
        40_070,
    ))
    .expect("claim1");
    assert!(!claim1.already_completed);
    block_on(CartModuleService::release_completion_claim(
        &store,
        &own,
        &cart.cart.id,
        claim1.lock_owner_token.as_deref(),
        40_075,
    ))
    .expect("release claim");

    let claim2 = block_on(CartModuleService::validate_and_claim_completion(
        &store,
        &cust_ctx,
        base_complete_in(&valid_hash, 105_000, false, HashSet::new()),
        None,
        40_080,
    ))
    .expect("claim2");

    // Simulate concurrent OCC winner bumping cart version before finalize -> must return Conflict + roll back outbox
    let outbox_before = store.inner.count_outbox(&shop);
    store.arm_once(SqlStmt::new(
        "UPDATE carts SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&cart.cart.id).into()],
    ));
    let ord_id = OrderId::new();
    let err_race = block_on(CartModuleService::finalize_cart_completed_occ(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        cart.cart.version,
        Some(ord_id.clone()),
        None,
        claim2.lock_owner_token.as_deref(),
        40_090,
    ))
    .expect_err("expected error");
    assert!(matches!(err_race, EngineError::Conflict { .. }));
    assert_eq!(store.inner.count_outbox(&shop), outbox_before);

    // Winner finalize at bumped version + 1 succeeds & idempotent retry returns completed_order_id
    let done = block_on(CartModuleService::finalize_cart_completed_occ(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        cart.cart.version + 1,
        Some(ord_id.clone()),
        None,
        claim2.lock_owner_token.as_deref(),
        40_100,
    ))
    .expect("finalize win");
    assert_eq!(done.cart.status, CartStatus::Completed);
    assert_eq!(done.cart.completed_order_id, Some(ord_id.clone()));

    let retry = block_on(CartModuleService::validate_and_claim_completion(
        &store,
        &cust_ctx,
        base_complete_in(&valid_hash, 105_000, false, HashSet::new()),
        None,
        40_110,
    ))
    .expect("idempotent complete retry");
    assert!(retry.already_completed);
    assert_eq!(retry.completed_order_id, Some(ord_id));

    // Concurrent guest_cart version bump during merge aborts atomically & prevents target duplication
    let g_race = create_empty_guest_cart(&store, &sink, &shop, "sess_race_g", CurrencyCode::INR, 40_120);
    let g_race = block_on(CartModuleService::add_line_items(
        &store, &sink, &own, &g_race.cart.id, g_race.cart.version, None,
        vec![sample_line("Stall", 1, 10_000, None, None)], 40_121,
    )).expect("add race item");
    let t_race = create_empty_guest_cart(&store, &sink, &shop, "sess_race_t", CurrencyCode::INR, 40_122);
    let t_race = block_on(CartModuleService::transfer_cart_customer(
        &store, &sink, &own, &t_race.cart.id, &cust_id, None, None, 40_123,
    )).expect("own target");
    store.arm_once(SqlStmt::new(
        "UPDATE carts SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&g_race.cart.id).into()],
    ));
    let merge_err = block_on(CartModuleService::merge_guest_cart_into_customer(
        &store, &sink, &cust_ctx, &cust_id,
        MergeCartsInput {
            source_guest_cart_id: g_race.cart.id,
            guest_session_token: "sess_race_g".to_string(),
            target_customer_cart_id: Some(t_race.cart.id.clone()),
            cap_to_max_purchase: false,
        },
        40_125,
    )).expect_err("guest OCC race must abort");
    assert!(matches!(merge_err, EngineError::Conflict { .. }));
    let clean_target = block_on(CartModuleService::retrieve_cart(&store, &own, &t_race.cart.id, None)).expect("target");
    assert!(clean_target.items.is_empty());
}
