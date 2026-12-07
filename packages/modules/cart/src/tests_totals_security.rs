//! Real SQLite tests for exact zero-float decimal totals, tax-inclusive adjustments,
//! multi-currency digits, price tamper shield, MRP cap, MOQ/steps & storefront RBAC isolation.
#![allow(clippy::expect_used)]

use crate::inputs::{
    AddShippingMethodInput, ApplyCreditLineInput, EvaluatePreviewInput, ReplaceAdjustmentInput,
    ReplaceTaxLineInput, UpdateCartInput,
};
use crate::models::{CreditLineKind, TaxComponent};
use crate::service::CartModuleService;
use crate::test_sqlite::{
    create_empty_guest_cart, owner_ctx, sample_line, setup_cart_db, storefront_ctx,
};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::{HashMap, HashSet};
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError};

#[test]
fn tax_exclusive_and_inclusive_totals_and_multi_currency_math() {
    let (store, sink, shop) = setup_cart_db();
    let own = owner_ctx(shop.clone());
    let guest_tok = "sess_totals_001";
    let mut cart = create_empty_guest_cart(&store, &sink, &shop, guest_tok, CurrencyCode::INR, 10_000);

    // Line 1: Tax-exclusive INR 1000.00 (100_000 paise) qty 2 -> 200_000 subtotal, 10_000 discount, 18% GST (9% CGST + 9% SGST)
    let mut line_ex = sample_line("Cotton Tee", 2, 100_000, None, None);
    line_ex.is_tax_inclusive = false;

    // Line 2: Tax-inclusive INR 1180.00 (118_000 paise) qty 1 with 18% tax -> subtotal 100_000, tax 18_000;
    // tax-inclusive promo of 11_800 -> discount_subtotal 10_000, taxable 90_000 -> tax 16_200, total 106_200.
    let mut line_inc = sample_line("Ceramic Mug", 1, 118_000, None, None);
    line_inc.is_tax_inclusive = true;

    cart = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        cart.cart.version,
        None,
        vec![line_ex, line_inc],
        10_100,
    ))
    .expect("add 2 items");

    cart = block_on(CartModuleService::add_shipping_method(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        AddShippingMethodInput {
            expected_cart_version: cart.cart.version,
            seller_id: None,
            shipping_option_id: None,
            shipping_profile_id: None,
            collection_point_id: None,
            external_shipping_method_id: None,
            name: "Standard Air".to_string(),
            description: None,
            amount_minor: 10_000,
            is_tax_inclusive: false,
            data: Map::new(),
            metadata: Map::new(),
        },
        None,
        10_200,
    ))
    .expect("add shipping");

    let li_ex_id = cart.items.first().expect("line ex").id.to_string();
    let li_inc_id = cart.items.get(1).expect("line inc").id.to_string();
    let sm_id = cart.shipping_methods.first().expect("sm").id.to_string();

    cart = block_on(CartModuleService::sync_adjustments_and_tax_lines(
        &store,
        &sink,
        &own,
        &cart.cart.id,
        cart.cart.version,
        vec![
            ReplaceAdjustmentInput {
                target_id: li_ex_id.clone(),
                seller_id: None,
                promotion_id: None,
                code: Some("EX100".to_string()),
                description: None,
                amount_minor: 10_000,
                is_tax_inclusive: false,
                provider_id: None,
                metadata: Map::new(),
            },
            ReplaceAdjustmentInput {
                target_id: li_inc_id.clone(),
                seller_id: None,
                promotion_id: None,
                code: Some("INC100".to_string()),
                description: None,
                amount_minor: 11_800,
                is_tax_inclusive: true,
                provider_id: None,
                metadata: Map::new(),
            },
        ],
        vec![],
        vec![
            ReplaceTaxLineInput {
                target_id: li_ex_id.clone(),
                tax_rate_id: None,
                code: "CGST9".to_string(),
                description: None,
                rate_ppm: 90_000,
                amount_minor: None,
                tax_component: TaxComponent::Cgst,
                provider_id: None,
                data: Map::new(),
                metadata: Map::new(),
            },
            ReplaceTaxLineInput {
                target_id: li_ex_id,
                tax_rate_id: None,
                code: "SGST9".to_string(),
                description: None,
                rate_ppm: 90_000,
                amount_minor: None,
                tax_component: TaxComponent::Sgst,
                provider_id: None,
                data: Map::new(),
                metadata: Map::new(),
            },
            ReplaceTaxLineInput {
                target_id: li_inc_id,
                tax_rate_id: None,
                code: "GST18".to_string(),
                description: None,
                rate_ppm: 180_000,
                amount_minor: None,
                tax_component: TaxComponent::Igst,
                provider_id: None,
                data: Map::new(),
                metadata: Map::new(),
            },
        ],
        vec![ReplaceTaxLineInput {
            target_id: sm_id,
            tax_rate_id: None,
            code: "SHIP_GST18".to_string(),
            description: None,
            rate_ppm: 180_000,
            amount_minor: None,
            tax_component: TaxComponent::Igst,
            provider_id: None,
            data: Map::new(),
            metadata: Map::new(),
        }],
        10_300,
    ))
    .expect("sync adjustments and tax lines");

    let ex_t = &cart.items.first().expect("ex").totals;
    assert_eq!(ex_t.subtotal_minor, 200_000);
    assert_eq!(ex_t.discount_subtotal_minor, 10_000);
    assert_eq!(ex_t.tax_total_minor, 34_200); // (200_000 - 10_000) * 18%
    assert_eq!(ex_t.total_minor, 224_200);

    let inc_t = &cart.items.get(1).expect("inc").totals;
    assert_eq!(inc_t.subtotal_minor, 100_000);
    assert_eq!(inc_t.discount_subtotal_minor, 10_000);
    assert_eq!(inc_t.tax_total_minor, 16_200); // 90_000 * 18% (zero double tax!)
    assert_eq!(inc_t.total_minor, 106_200);
    assert_eq!(inc_t.original_total_minor, 118_000);

    let sm_t = &cart.shipping_methods.first().expect("sm").totals;
    assert_eq!(sm_t.subtotal_minor, 10_000);
    assert_eq!(sm_t.tax_total_minor, 1_800);
    assert_eq!(sm_t.total_minor, 11_800);

    assert_eq!(cart.totals.item_total_minor, 330_400);
    assert_eq!(cart.totals.shipping_total_minor, 11_800);
    assert_eq!(cart.totals.total_minor, 342_200);
    assert_eq!(cart.totals.remaining_for_free_shipping_minor, 0);

    // 0-decimal JPY currency cart test
    let jpy = create_empty_guest_cart(&store, &sink, &shop, "sess_jpy_001", CurrencyCode::JPY, 10_400);
    let jpy_cart = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &own,
        &jpy.cart.id,
        jpy.cart.version,
        None,
        vec![sample_line("Matcha", 3, 1_200, None, None)],
        10_500,
    ))
    .expect("add jpy");
    assert_eq!(jpy_cart.totals.total_minor, 3_600);
}

#[test]
fn tamper_custom_price_mrp_moq_gstin_and_store_credit_guards() {
    let (store, sink, shop) = setup_cart_db();
    let guest_ctx = storefront_ctx(shop.clone(), None);
    let cust_id = CustomerId::new();
    let cust_ctx = storefront_ctx(shop.clone(), Some(cust_id.clone()));
    let guest_tok = "sess_sec_001";
    let mut cart = create_empty_guest_cart(&store, &sink, &shop, guest_tok, CurrencyCode::INR, 20_000);

    // Storefront cannot escalate to is_custom_price = true
    let mut custom_in = sample_line("Custom Hack", 1, 100, None, None);
    custom_in.is_custom_price = true;
    let err_custom = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &guest_ctx,
        &cart.cart.id,
        cart.cart.version,
        Some(guest_tok),
        vec![custom_in],
        20_010,
    ))
    .expect_err("expected error");
    assert!(matches!(err_custom, EngineError::Forbidden { .. }));

    // Client unit price tampering fails with PriceTampered
    let mut tampered = sample_line("Silk Saree", 1, 50_000, None, None);
    tampered.client_submitted_unit_price_minor = Some(100);
    let err_tamper = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &guest_ctx,
        &cart.cart.id,
        cart.cart.version,
        Some(guest_tok),
        vec![tampered],
        20_020,
    ))
    .expect_err("expected error");
    assert!(matches!(err_tamper, EngineError::PriceTampered { expected_minor: 50_000, got_minor: 100 }));

    // Legal Metrology MRP ceiling check
    let mut over_mrp = sample_line("Bottle", 1, 25_000, None, None);
    over_mrp.unit_mrp_minor = Some(20_000);
    let err_mrp = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &guest_ctx,
        &cart.cart.id,
        cart.cart.version,
        Some(guest_tok),
        vec![over_mrp],
        20_030,
    ))
    .expect_err("expected error");
    assert!(matches!(err_mrp, EngineError::Validation { code: "PRICE_EXCEEDS_MRP", .. }));

    // MOQ + purchase_steps check
    let mut stepped = sample_line("Tile Box", 3, 10_000, None, None);
    stepped.min_purchase = 2;
    stepped.purchase_steps = 2; // valid: 2, 4, 6; invalid: 3
    let err_step = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &guest_ctx,
        &cart.cart.id,
        cart.cart.version,
        Some(guest_tok),
        vec![stepped.clone()],
        20_040,
    ))
    .expect_err("expected error");
    assert!(matches!(err_step, EngineError::Validation { code: "INVALID_PURCHASE_STEP", .. }));

    stepped.quantity = 4;
    cart = block_on(CartModuleService::add_line_items(
        &store,
        &sink,
        &guest_ctx,
        &cart.cart.id,
        cart.cart.version,
        Some(guest_tok),
        vec![stepped],
        20_050,
    ))
    .expect("valid step add");

    // Storefront checkout preview detects claimed grand total mismatch
    let err_preview = block_on(CartModuleService::evaluate_checkout_preview(
        &store,
        &guest_ctx,
        EvaluatePreviewInput {
            cart_id: cart.cart.id.clone(),
            client_submitted_total_minor: Some(100),
            client_submitted_line_prices: HashMap::new(),
            is_cod_payment: false,
            prepaid_advance_bps: None,
            cod_blocked_pins: HashSet::new(),
            customer_pincode: None,
        },
        None,
        Some(guest_tok),
    ))
    .expect_err("expected error");
    assert!(matches!(err_preview, EngineError::PriceTampered { .. }));

    // Guest cannot apply StoreCredit (authenticated customer required)
    let err_sc_guest = block_on(CartModuleService::apply_credit_line(
        &store,
        &sink,
        &guest_ctx,
        &cart.cart.id,
        ApplyCreditLineInput {
            expected_cart_version: cart.cart.version,
            kind: CreditLineKind::StoreCredit,
            reference: None,
            reference_id: Some("sc_1".to_string()),
            code_or_label: "Wallet".to_string(),
            amount_minor: 5_000,
            metadata: Map::new(),
        },
        Some(guest_tok),
        20_060,
    ))
    .expect_err("expected error");
    assert!(matches!(err_sc_guest, EngineError::Forbidden { .. }));

    // Transfer to customer, test paired tax identifier validation & redact_for_actor
    cart = block_on(CartModuleService::transfer_cart_customer(
        &store,
        &sink,
        &cust_ctx,
        &cart.cart.id,
        &cust_id,
        Some("cust@example.in"),
        Some(guest_tok),
        20_070,
    ))
    .expect("transfer");

    // Kind without value fails pair rule
    let err_tax_pair = block_on(CartModuleService::update_cart(
        &store,
        &sink,
        &cust_ctx,
        &cart.cart.id,
        UpdateCartInput {
            expected_version: cart.cart.version,
            tax_identifier_kind: Some("GSTIN".to_string()),
            ..Default::default()
        },
        &HashSet::new(),
        None,
        20_080,
    ))
    .expect_err("expected error");
    assert!(matches!(err_tax_pair, EngineError::Validation { code: "TAX_IDENTIFIER_PAIR_REQUIRED", .. }));

    // Redaction hides session_token_sha256 from storefront responses
    let redacted = CartModuleService::redact_for_actor(&cust_ctx, &cart).expect("redact");
    assert!(redacted.get("session_token_sha256").is_none());
}
