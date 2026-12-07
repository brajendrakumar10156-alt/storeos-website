//! Real SQLite tests for scanner-safe 2-step cart recovery, `/c/` product-only reorder links,
//! and returning-shopper health sweep (`storeos-cart`).
#![allow(clippy::expect_used)]

use crate::inputs::{
    IssueRecoveryTokenInput, IssueReorderLinkInput, RawReorderSourceLine, SweepHealthCatalogState,
};
use crate::models::CartLineKind;
use crate::models_ops::{RecoveryChannel, RecoveryDecision};
use crate::service::CartModuleService;
use crate::test_sqlite::{
    create_empty_guest_cart, owner_ctx, sample_line, setup_cart_db, storefront_ctx,
};
use futures::executor::block_on;
use std::collections::{HashMap, HashSet};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, EngineError, OrderId, ProductId, VariantId,
};

#[test]
fn scanner_safe_recovery_product_only_reorder_and_health_sweep() {
    let (store, sink, shop) = setup_cart_db();
    let own = owner_ctx(shop.clone());
    let cust_id = CustomerId::new();
    let cust_ctx = storefront_ctx(shop.clone(), Some(cust_id.clone()));
    let guest_ctx = storefront_ctx(shop.clone(), None);

    let mut cart = create_empty_guest_cart(&store, &sink, &shop, "sess_rec_orig", CurrencyCode::INR, 10_000);
    cart = block_on(CartModuleService::transfer_cart_customer(
        &store, &sink, &own, &cart.cart.id, &cust_id, None, None, 10_010,
    ))
    .expect("cust");
    let v_keep = VariantId::new();
    let v_drop = VariantId::new();
    let mut l1 = sample_line("Kept Item", 5, 10_000, None, None);
    l1.variant_id = Some(v_keep.clone());
    let mut l2 = sample_line("OOS Item", 1, 20_000, None, None);
    l2.variant_id = Some(v_drop);

    cart = block_on(CartModuleService::add_line_items(
        &store, &sink, &own, &cart.cart.id, cart.cart.version, None, vec![l1, l2], 10_020,
    ))
    .expect("add items");

    let candidates = block_on(CartModuleService::list_abandoned_candidates(
        &store, &own, 20_000, 1, 20,
    ))
    .expect("abandoned");
    assert_eq!(candidates.len(), 1);
    block_on(CartModuleService::advance_winback_stage(
        &store, &sink, &own, &cart.cart.id, 1, RecoveryChannel::Whatsapp, 25_000,
    ))
    .expect("winback stage 1");

    let tok = "rec_tok_secret_1234";
    let _issued = block_on(CartModuleService::issue_recovery_token(
        &store,
        &own,
        IssueRecoveryTokenInput {
            cart_id: cart.cart.id.clone(),
            plain_token: tok.to_string(),
            stage: 1,
            channel: RecoveryChannel::Email,
            ttl_ms: 86_400_000,
        },
        25_010,
    ))
    .expect("issue recovery");

    let d1 = block_on(CartModuleService::inspect_recovery_link(
        &store, &guest_ctx, tok, 25_020,
    ))
    .expect("inspect guest");
    assert!(matches!(d1, RecoveryDecision::LoginRequired { .. }));

    let d2 = block_on(CartModuleService::inspect_recovery_link(
        &store, &cust_ctx, tok, 25_030,
    ))
    .expect("inspect cust");
    assert!(matches!(d2, RecoveryDecision::Ready { item_count: 6, .. }));

    let restored = block_on(CartModuleService::confirm_restore_recovery_link(
        &store, &sink, &cust_ctx, tok, "sess_restored_fresh_9", 25_040,
    ))
    .expect("restore");
    assert_eq!(restored.cart.id, cart.cart.id);

    let d_after = block_on(CartModuleService::inspect_recovery_link(
        &store, &cust_ctx, tok, 25_050,
    ))
    .expect("inspect after");
    assert!(matches!(d_after, RecoveryDecision::AlreadyRestored { .. }));

    let replay_err = block_on(CartModuleService::confirm_restore_recovery_link(
        &store, &sink, &cust_ctx, tok, "sess_restored_fresh_10", 25_060,
    ))
    .expect_err("expected error");
    assert!(matches!(replay_err, EngineError::Conflict { .. }));

    let mut buyable = HashSet::new();
    buyable.insert(v_keep.clone());
    let mut avail = HashMap::new();
    avail.insert(v_keep, 3);
    let sweep = block_on(CartModuleService::sweep_cart_health(
        &store,
        &sink,
        &cust_ctx,
        &cart.cart.id,
        &SweepHealthCatalogState {
            expected_cart_version: restored.cart.version,
            buyable_variant_ids: buyable,
            available_qty_by_variant: avail,
            active_promo_codes: HashSet::new(),
            valid_collection_point_ids: HashSet::new(),
            shipping_option_seller_map: HashMap::new(),
        },
        None,
        25_070,
    ))
    .expect("sweep health");
    assert!(sweep.mutated);
    assert_eq!(sweep.warnings.len(), 2);

    let reorder_tok = "REORDER_WHATSAPP_99";
    let reord = block_on(CartModuleService::issue_reorder_link(
        &store,
        &sink,
        &own,
        IssueReorderLinkInput {
            source_order_id: OrderId::new(),
            customer_id: Some(cust_id),
            plain_token: reorder_tok.to_string(),
            raw_lines: vec![
                RawReorderSourceLine {
                    line_kind: CartLineKind::Product,
                    product_id: Some(ProductId::new()),
                    variant_id: Some(VariantId::new()),
                    seller_id: None,
                    sku: Some("SKU-COFFEE".to_string()),
                    title: "Filter Coffee".to_string(),
                    quantity: 2,
                    unit_price_minor: 35_000,
                    line_checksum_sha256: "chk1".to_string(),
                },
                RawReorderSourceLine {
                    line_kind: CartLineKind::Fee,
                    product_id: None,
                    variant_id: None,
                    seller_id: None,
                    sku: None,
                    title: "Old Promo Credit Line".to_string(),
                    quantity: 1,
                    unit_price_minor: 0,
                    line_checksum_sha256: "chk2".to_string(),
                },
            ],
            max_uses: 1,
            ttl_ms: 86_400_000,
        },
        25_080,
    ))
    .expect("issue reorder");
    assert_eq!(reord.relative_path, "/c/REORDER_WHATSAPP_99");
    assert_eq!(reord.items.len(), 1);

    let re_cart = block_on(CartModuleService::redeem_reorder_link(
        &store, &sink, &cust_ctx, reorder_tok, "sess_reord_new_1", CurrencyCode::INR, 25_090,
    ))
    .expect("redeem");
    assert_eq!(re_cart.items.len(), 1);
    assert_eq!(re_cart.totals.total_minor, 70_000);

    let exhaust_err = block_on(CartModuleService::redeem_reorder_link(
        &store, &sink, &cust_ctx, reorder_tok, "sess_reord_new_2", CurrencyCode::INR, 25_100,
    ))
    .expect_err("expected error");
    assert!(matches!(exhaust_err, EngineError::Conflict { .. }));
}
