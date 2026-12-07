//! TDD test suite for Task 9 (Part 2): Payment-offer HMAC quote verification
//! (`RejectPayment` vs `DowngradeToFullCapture`), expiry/tamper guards, and card alias velocity.
#![allow(clippy::expect_used)]

use crate::crud_promotions::PromotionCrudOps;
use crate::migrations::apply_migrations;
use crate::models::{
    CalcKind, CostBearer, ExclusiveScope, GstDiscountMode, PaymentOfferMismatchPolicy,
    PaymentQuoteStatus, PickerMode, PromoBitmask, PromoStatus, PromoType, PromotionLane,
    SelectionStrategy, StackingMode, TargetSelection, TargetType,
};
use crate::models_requests::{
    ClaimCheckoutPromoItem, ClaimCheckoutRequest, CreateApplicationMethodInput,
    CreatePaymentOfferQuoteRequest, CreatePromotionFullRequest,
};
use crate::payment_quote_ops::PaymentQuoteOps;
use crate::redemption_ops::RedemptionOps;
use crate::repository_codes::CodeRepository;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use serde_json::Value;
use storeos_kernel::types::{EngineError, ShopId};

fn pay_promo_req(
    code: &str,
    mismatch: PaymentOfferMismatchPolicy,
    card_limit: Option<i64>,
) -> CreatePromotionFullRequest {
    CreatePromotionFullRequest {
        seller_id: None,
        campaign_id: None,
        code: Some(code.to_string()),
        promo_type: PromoType::PaymentOffer,
        status: Some(PromoStatus::Active),
        is_automatic: true,
        is_tax_inclusive: false,
        gst_discount_mode: GstDiscountMode::PreSupplySec153a,
        lane: PromotionLane::PaymentOffer,
        stacking_mode: StackingMode::Stackable,
        exclusive_scope: ExclusiveScope::MerchandiseLanes1To3,
        selection_strategy: SelectionStrategy::BestCustomerValue,
        priority: 10,
        prevent_combination: false,
        exclusion_ids: Vec::new(),
        bitmask: PromoBitmask::empty(),
        allow_fx_conversion: false,
        allow_buy_item_as_target: false,
        usage_limit: Some(50),
        per_customer_limit: None,
        per_card_alias_limit: card_limit,
        only_for_staff: false,
        skip_on_sale_items: false,
        stack_with_catalog_promos: true,
        skip_on_b2b_negotiated: false,
        block_quotes_and_rfp: true,
        payment_offer_mismatch_policy: mismatch,
        cost_bearer: CostBearer::Seller,
        shared_platform_bps: 0,
        generate_shareable_path: false,
        channel_ids: Vec::new(),
        country_codes: Vec::new(),
        currency_codes: Vec::new(),
        customer_group_ids: Vec::new(),
        customer_ids: Vec::new(),
        localized_labels: Value::Null,
        schedules: Vec::new(),
        starts_at_ms: None,
        ends_at_ms: None,
        rule_ast: None,
        app_method: Some(CreateApplicationMethodInput {
            calc_kind: CalcKind::Fixed,
            target_type: TargetType::ItemsPlusShipping,
            allocation: None,
            target_selection: TargetSelection::MostExpensiveFirst,
            value_minor: 5_000,
            rate_bps: 0,
            max_discount_minor: None,
            currency_code: Some("INR".to_string()),
            apply_every_nth: None,
            apply_to_quantity: None,
            max_quantity: None,
            buy_rules_min_quantity: None,
            first_item_value: 0,
            additional_item_value: 0,
            threshold_minor: 0,
            gift_variant_id: None,
            gift_qty: 0,
            free_shipping_override: false,
            picker_mode: PickerMode::Horizontal,
            margin_kind: None,
            margin_value: 0,
            metadata: Value::Null,
        }),
        rules: Vec::new(),
        set_groups: Vec::new(),
        tier_slabs: Vec::new(),
        metadata: Value::Null,
    }
}

#[test]
fn payment_offer_quote_hmac_mismatch_reject_vs_downgrade_policy_and_card_velocity() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 100)).expect("mig");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);

    let p_rej = block_on(PromotionCrudOps::create_promotion_full(
        &store,
        &sink,
        &owner,
        pay_promo_req("HDFC10", PaymentOfferMismatchPolicy::RejectPayment, Some(1)),
        b"pep",
        1_000,
    ))
    .expect("p1");

    let q_rej = block_on(PaymentQuoteOps::create_payment_offer_quote(
        &store,
        &sink,
        &sf,
        CreatePaymentOfferQuoteRequest {
            promotion_id: p_rej.promotion.id.clone(),
            order_or_cart_id: "c_pay1".to_string(),
            instrument_fingerprint_raw: "bin4111:hdfc:visa".to_string(),
            eligible_base_minor: 100_000,
            offer_discount_minor: 5_000,
            cashback_minor: 0,
            currency_code: "INR".to_string(),
            ttl_ms: 60_000,
        },
        b"pep",
        1_100,
    ))
    .expect("q1");
    assert_eq!(q_rej.status, PaymentQuoteStatus::Quoted);

    let err_rej = block_on(PaymentQuoteOps::verify_and_lock_payment_offer(
        &store,
        &sink,
        &sf,
        &q_rej.id,
        "bin5500:icici:mc",
        Some("alias_1"),
        b"pep",
        1_200,
    ));
    assert!(matches!(err_rej, Err(EngineError::Validation { .. })));

    let p_down = block_on(PromotionCrudOps::create_promotion_full(
        &store,
        &sink,
        &owner,
        pay_promo_req("ICICI10", PaymentOfferMismatchPolicy::DowngradeToFullCapture, None),
        b"pep",
        1_300,
    ))
    .expect("p2");
    let q_down = block_on(PaymentQuoteOps::create_payment_offer_quote(
        &store,
        &sink,
        &sf,
        CreatePaymentOfferQuoteRequest {
            promotion_id: p_down.promotion.id,
            order_or_cart_id: "c_pay2".to_string(),
            instrument_fingerprint_raw: "bin5500:icici:mc".to_string(),
            eligible_base_minor: 100_000,
            offer_discount_minor: 5_000,
            cashback_minor: 0,
            currency_code: "INR".to_string(),
            ttl_ms: 60_000,
        },
        b"pep",
        1_400,
    ))
    .expect("q2");
    let decision = block_on(PaymentQuoteOps::verify_and_lock_payment_offer(
        &store,
        &sink,
        &sf,
        &q_down.id,
        "wrong_upi_app",
        Some("alias_2"),
        b"pep",
        1_500,
    ))
    .expect("downgrade");
    assert!(decision.downgraded_to_full_capture);
    assert_eq!(decision.locked_discount_minor, 0);

    block_on(RedemptionOps::claim_promotions_for_checkout(
        &store,
        &sink,
        &sf,
        ClaimCheckoutRequest {
            order_or_cart_id: "c_vel1".to_string(),
            order_group_id: None,
            customer_id: None,
            customer_identity_raw: Some("vel@in.co".to_string()),
            card_alias_hmac: Some("alias_1".to_string()),
            currency_code: "INR".to_string(),
            items: vec![ClaimCheckoutPromoItem {
                promotion_id: p_rej.promotion.id.clone(),
                promotion_code: Some("HDFC10".to_string()),
                claimed_discount_minor: 5_000,
                seller_cost_minor: 5_000,
                platform_cost_minor: 0,
                fx_rate_ppm: 1_000_000,
                seller_shares_json: "[]".to_string(),
                hsn_gst_shares_json: "[]".to_string(),
                line_shares_json: "[]".to_string(),
                quote_id: None,
            }],
        },
        b"pep",
        1_600,
    ))
    .expect("vel claim");
    assert_eq!(
        block_on(CodeRepository::count_card_alias_redemptions(
            &store,
            &shop,
            &p_rej.promotion.id,
            "alias_1"
        ))
        .expect("cnt"),
        1
    );
    let q_vel2 = block_on(PaymentQuoteOps::create_payment_offer_quote(
        &store,
        &sink,
        &sf,
        CreatePaymentOfferQuoteRequest {
            promotion_id: p_rej.promotion.id,
            order_or_cart_id: "c_pay3".to_string(),
            instrument_fingerprint_raw: "bin4111:hdfc:visa".to_string(),
            eligible_base_minor: 100_000,
            offer_discount_minor: 5_000,
            cashback_minor: 0,
            currency_code: "INR".to_string(),
            ttl_ms: 60_000,
        },
        b"pep",
        1_700,
    ))
    .expect("q_vel2");
    let vel_err = block_on(PaymentQuoteOps::verify_and_lock_payment_offer(
        &store,
        &sink,
        &sf,
        &q_vel2.id,
        "bin4111:hdfc:visa",
        Some("alias_1"),
        b"pep",
        1_800,
    ));
    assert!(matches!(vel_err, Err(EngineError::Validation { .. })));
}
