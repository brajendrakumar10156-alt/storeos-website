//! TDD test suite for 5-lane waterfall, speculative `Exclusive`, dynamic re-testing, `0`-pruning,
//! `is_tax_inclusive` vs `ex_tax`, FX conversion opt-in, `FlexiRate`/`PriceSack`, & `FLAG_EXCLUDE_SALE`.
#![allow(clippy::expect_used)]

use crate::catalog_materializer::materialize_catalog_discounts_for_variants;
use crate::engine_calc::evaluate_promotions_pipeline;
use crate::models::{
    AllocationKind, CalcKind, CampaignBudgetRecord, CostBearer, DocumentKind, ExclusiveScope,
    GstDiscountMode, PaymentOfferMismatchPolicy, PickerMode, PromoBitmask, PromoStatus, PromoType,
    PromotionAggregate, PromotionAppMethodRecord, PromotionLane, PromotionRecord,
    SelectionStrategy, StackingMode, TargetSelection, TargetType, BudgetType,
};
use crate::models_eval::RejectionCode;
use crate::models_inputs::{
    PromoFxSnapshot, PromotionEvalContext, PromotionLineInput, PromotionPaymentInput,
    PromotionShippingInput,
};
use crate::models_rules::{RuleAstNode, RuleOp, RulePredicate};
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::HashMap;
use storeos_currency::CurrencyRateFactorDto;
use storeos_kernel::types::{
    CampaignBudgetId, CampaignId, CartId, CurrencyCode, CustomerId, PromotionAppMethodId,
    PromotionId, ShopId,
};

fn mk_line(id: &str, price: i64, inc_price: Option<i64>, qty: i64, seller: Option<&str>, sale: bool) -> PromotionLineInput {
    PromotionLineInput {
        line_id: id.to_string(),
        product_id: format!("prod_{id}"),
        variant_id: format!("var_{id}"),
        seller_id: seller.map(ToString::to_string),
        product_type_id: None,
        category_ids: vec!["apparel".to_string()],
        collection_ids: Vec::new(),
        tag_ids: Vec::new(),
        hsn_code: Some("610910".to_string()),
        gst_rate_ppm: 180_000,
        is_discountable: true,
        is_giftcard: false,
        is_b2b_negotiated: false,
        has_materialized_catalog_discount: sale,
        catalog_stacks_with_cart: true,
        compare_at_unit_minor: if sale { Some(price + 10_000) } else { None },
        unit_price_minor: price,
        tax_inclusive_unit_minor: inc_price,
        quantity: qty,
        weight_grams: 100,
        volume_cm3: 100,
        free_shipping_ineligible: false,
    }
}

fn mk_ctx(lines: Vec<PromotionLineInput>, shipping: Vec<PromotionShippingInput>) -> PromotionEvalContext {
    PromotionEvalContext {
        shop_id: ShopId::new().as_str().to_string(),
        order_or_cart_id: CartId::new().as_str().to_string(),
        order_group_id: None,
        document_kind: DocumentKind::Cart,
        recalculate_shipping_promotions: true,
        sales_channel_id: Some("web".to_string()),
        country_code: Some("IN".to_string()),
        province_code: None,
        postal_code: None,
        currency_code: CurrencyCode::INR,
        fx_snapshot: None,
        eval_time_ms: 1_765_000_000_000,
        timezone_offset_secs: 19_800,
        customer_id: Some(CustomerId::new()),
        customer_group_ids: Vec::new(),
        company_id: None,
        is_staff: false,
        completed_orders_count: 1,
        days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0,
        customer_identity_hmac: Some("id1".to_string()),
        rto_risk_score: 0,
        disable_promotions: false,
        locale: None,
        lines,
        shipping_methods: shipping,
        payment: Some(PromotionPaymentInput {
            method_kind: "upi".to_string(),
            upi_app_name: Some("gpay".to_string()),
            ..Default::default()
        }),
        entered_coupon_codes: Vec::new(),
        parked_coupon_codes: Vec::new(),
        visit_path: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn mk_agg(
    code: &str,
    lane: PromotionLane,
    stacking: StackingMode,
    priority: i32,
    calc: CalcKind,
    target: TargetType,
    val: i64,
    bps: u16,
) -> PromotionAggregate {
    let pid = PromotionId::new();
    let shop = ShopId::new();
    PromotionAggregate {
        promotion: PromotionRecord {
            id: pid.clone(),
            shop_id: shop.clone(),
            seller_id: None,
            campaign_id: None,
            code: Some(code.to_string()),
            promo_type: PromoType::Standard,
            status: PromoStatus::Active,
            is_automatic: true,
            is_tax_inclusive: false,
            gst_discount_mode: GstDiscountMode::PreSupplySec153a,
            lane,
            stacking_mode: stacking,
            exclusive_scope: ExclusiveScope::MerchandiseLanes1To3,
            selection_strategy: SelectionStrategy::BestCustomerValue,
            priority,
            prevent_combination: stacking == StackingMode::Exclusive,
            exclusion_ids: Vec::new(),
            bitmask: PromoBitmask::empty(),
            allow_fx_conversion: false,
            allow_buy_item_as_target: false,
            usage_limit: None,
            usage_claims_count: 0,
            used_count: 0,
            per_customer_limit: None,
            per_card_alias_limit: None,
            only_for_staff: false,
            skip_on_sale_items: false,
            stack_with_catalog_promos: true,
            skip_on_b2b_negotiated: false,
            block_quotes_and_rfp: true,
            payment_offer_mismatch_policy: PaymentOfferMismatchPolicy::RejectPayment,
            cost_bearer: CostBearer::Seller,
            shared_platform_bps: 0,
            shareable_path: None,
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
            metadata: Value::Null,
            version: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
        },
        campaign_budget: None,
        campaign_restore_on_return: false,
        app_method: Some(PromotionAppMethodRecord {
            id: PromotionAppMethodId::new(),
            shop_id: shop,
            promotion_id: pid,
            calc_kind: calc,
            target_type: target,
            allocation: Some(AllocationKind::Across),
            target_selection: TargetSelection::MostExpensiveFirst,
            value_minor: val,
            rate_bps: bps,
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
            version: 1,
        }),
        rules: Vec::new(),
        set_groups: Vec::new(),
        tier_slabs: Vec::new(),
    }
}

#[test]
fn five_lane_waterfall_and_speculative_exclusive_rolls_back_l1_l2_keeps_l4_l5() {
    // Cart: 100_000 shirt + 10_000 shipping.
    // L1: 10% catalog sale (10_000) stackable.
    // L3: Exclusive "BIG30" (30% off original L1-L3 merchandise = 30_000) beats L1 10_000!
    // Exclusive scope = MerchandiseLanes1To3 -> L1 rolls back cleanly, L3 = 30_000, AND L4 FreeShipping (10_000) + L5 Bank/UPI 5_000 STILL APPLY!
    let lines = vec![mk_line("l1", 100_000, None, 1, None, false)];
    let ships = vec![PromotionShippingInput {
        shipping_method_id: "sm1".to_string(),
        shipping_option_id: None,
        courier_id: Some("delhivery".to_string()),
        seller_id: None,
        amount_minor: 10_000,
        tax_inclusive_amount_minor: None,
    }];
    let ctx = mk_ctx(lines, ships);

    let p_l1 = mk_agg("L1SALE", PromotionLane::LineCatalog, StackingMode::Stackable, 20, CalcKind::Percentage, TargetType::Items, 0, 1000);
    let p_l3_excl = mk_agg("BIG30", PromotionLane::OrderBasket, StackingMode::Exclusive, 10, CalcKind::Percentage, TargetType::Order, 0, 3000);
    let mut p_l4_ship = mk_agg("FREESHIP", PromotionLane::Shipping, StackingMode::Stackable, 5, CalcKind::Percentage, TargetType::ShippingMethods, 0, 10_000);
    p_l4_ship.app_method.as_mut().expect("am").free_shipping_override = true;
    let mut p_l5_upi = mk_agg("UPI50", PromotionLane::PaymentOffer, StackingMode::Stackable, 1, CalcKind::Fixed, TargetType::ItemsPlusShipping, 5_000, 0);
    p_l5_upi.promotion.promo_type = PromoType::PaymentOffer;

    let res = evaluate_promotions_pipeline(
        &ctx,
        &[p_l1.clone(), p_l3_excl.clone(), p_l4_ship, p_l5_upi],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        b"pepper",
    )
    .expect("eval");

    assert_eq!(res.total_merchandise_discount_minor, 30_000);
    assert_eq!(res.total_shipping_discount_minor, 10_000);
    assert_eq!(res.total_payment_discount_minor, 5_000);
    assert!(!res.applied_promotions.iter().any(|a| a.promotion_id == p_l1.promotion.id));
    assert!(res.applied_promotions.iter().any(|a| a.promotion_id == p_l3_excl.promotion.id));
}

#[test]
fn dynamic_retest_invalidates_second_promo_and_prunes_zero_benefit() {
    // Cart = 100_000. P1 (priority 20) takes 20_000 off -> running subtotal becomes 80_000.
    // P2 (priority 10) requires CartSubtotal >= 90_000 -> MUST fail dynamic re-test!
    // P3 yields 0 discount (Percent 0%) -> MUST be pruned so zero usage consumed!
    let lines = vec![mk_line("l1", 100_000, None, 1, None, false)];
    let ctx = mk_ctx(lines, Vec::new());

    let p1 = mk_agg("FIRST20K", PromotionLane::OrderBasket, StackingMode::Stackable, 20, CalcKind::Fixed, TargetType::Order, 20_000, 0);
    let mut p2 = mk_agg("NEED90K", PromotionLane::OrderBasket, StackingMode::Stackable, 10, CalcKind::Fixed, TargetType::Order, 5_000, 0);
    p2.promotion.rule_ast = Some(RuleAstNode::Predicate(RulePredicate::CartSubtotal {
        op: RuleOp::Gte,
        values: vec![90_000],
    }));
    let p3_zero = mk_agg("ZERO", PromotionLane::OrderBasket, StackingMode::Stackable, 5, CalcKind::Percentage, TargetType::Order, 0, 0);

    let res = evaluate_promotions_pipeline(
        &ctx,
        &[p1.clone(), p2.clone(), p3_zero.clone()],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        b"pepper",
    )
    .expect("eval");

    assert_eq!(res.total_merchandise_discount_minor, 20_000);
    assert_eq!(res.applied_promotions.len(), 1);
    assert!(res.diagnostics.iter().any(|d| d.code_or_promo == "ZERO" && d.rejection_code == RejectionCode::ZeroBenefitPruned));
}

#[test]
fn admin_tax_inclusive_vs_ex_tax_toggle_and_fx_conversion_opt_in() {
    // Line: pre-tax unit = 100_000, MRP tax-inclusive unit = 118_000 (18% GST).
    // Admin chooses `is_tax_inclusive = true` with Fixed 11_800 off -> payable_discount = 11_800, ex_tax_discount = 10_000!
    // Plus FX opt-in: USD promo $10 (1_000 cents) * 85 INR/USD => 85_000 paise! Without opt-in, rejected CurrencyMismatch!
    let lines = vec![mk_line("l1", 100_000, Some(118_000), 1, None, false)];
    let mut ctx = mk_ctx(lines, Vec::new());
    ctx.fx_snapshot = Some(PromoFxSnapshot {
        base_currency: CurrencyCode::USD,
        rates: vec![CurrencyRateFactorDto {
            currency: CurrencyCode::INR,
            to_factor: Decimal::new(85, 0),
            from_factor: Decimal::new(1, 0) / Decimal::new(85, 0),
        }],
        expires_at_ms: i64::MAX,
    });

    let mut p_inc = mk_agg("MRPINC", PromotionLane::LineCatalog, StackingMode::Stackable, 20, CalcKind::Fixed, TargetType::Items, 11_800, 0);
    p_inc.promotion.is_tax_inclusive = true;

    let mut p_fx_strict = mk_agg("USDSTRICT", PromotionLane::OrderBasket, StackingMode::Stackable, 10, CalcKind::Fixed, TargetType::Order, 1_000, 0);
    p_fx_strict.app_method.as_mut().expect("am").currency_code = Some("USD".to_string());
    p_fx_strict.promotion.allow_fx_conversion = false;

    let mut p_fx_opt = mk_agg("USDOPT", PromotionLane::OrderBasket, StackingMode::Stackable, 5, CalcKind::Fixed, TargetType::Order, 1_000, 0);
    p_fx_opt.app_method.as_mut().expect("am").currency_code = Some("USD".to_string());
    p_fx_opt.promotion.allow_fx_conversion = true;
    p_fx_opt.campaign_budget = Some(CampaignBudgetRecord {
        id: CampaignBudgetId::new(),
        shop_id: p_fx_opt.promotion.shop_id.clone(),
        campaign_id: CampaignId::new(),
        budget_type: BudgetType::Spend,
        currency_code: Some("USD".to_string()),
        allow_fx_conversion: true,
        attribute_key: None,
        limit_minor: Some(5_000),
        used_minor: 0,
        limit_per_attr_minor: None,
        version: 1,
        created_at_ms: 1,
        updated_at_ms: 1,
    });

    let res = evaluate_promotions_pipeline(
        &ctx,
        &[p_inc.clone(), p_fx_strict, p_fx_opt.clone()],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        b"pepper",
    )
    .expect("eval");

    let inc_applied = res.applied_promotions.iter().find(|a| a.promotion_id == p_inc.promotion.id).expect("inc");
    assert_eq!(inc_applied.payable_discount_minor, 11_800);
    assert_eq!(inc_applied.ex_tax_discount_minor, 10_000);
    assert!(!res.applied_promotions.iter().any(|a| a.code.as_deref() == Some("USDSTRICT")));
    let fx_applied = res.applied_promotions.iter().find(|a| a.promotion_id == p_fx_opt.promotion.id).expect("fx");
    assert_eq!(fx_applied.payable_discount_minor, 85_000);
}

#[test]
fn flexi_rate_price_sack_percent_with_cap_and_largest_remainder_zero_drift() {
    // Line qty=4 * 10_000 = 40_000 + Line2 30_000 = 70_000.
    // 1. FlexiRate: first=5_000 + add=1_000 (max_quantity=3) => 5_000 + 2*1_000 = 7_000.
    // 2. PriceSack: threshold 50_000 => 4_000.
    // 3. PercentWithCap: 20% capped at 3_333 across 2 lines -> exact integer split summing to 3_333.
    let lines = vec![
        mk_line("l1", 10_000, None, 4, None, false),
        mk_line("l2", 30_000, None, 1, None, false),
    ];
    let ctx = mk_ctx(lines, Vec::new());

    let mut p_flexi = mk_agg("FLEXI", PromotionLane::OrderBasket, StackingMode::Stackable, 30, CalcKind::FlexiRate, TargetType::Items, 0, 0);
    let am_f = p_flexi.app_method.as_mut().expect("am");
    am_f.first_item_value = 5_000;
    am_f.additional_item_value = 1_000;
    am_f.max_quantity = Some(3);

    let mut p_sack = mk_agg("SACK", PromotionLane::OrderBasket, StackingMode::Stackable, 20, CalcKind::PriceSack, TargetType::Order, 4_000, 0);
    p_sack.app_method.as_mut().expect("am").threshold_minor = 50_000;

    let mut p_cap = mk_agg("CAP20", PromotionLane::OrderBasket, StackingMode::Stackable, 10, CalcKind::PercentWithCap, TargetType::Order, 0, 2_000);
    p_cap.app_method.as_mut().expect("am").max_discount_minor = Some(3_333);

    let res = evaluate_promotions_pipeline(
        &ctx,
        &[p_flexi, p_sack, p_cap],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        b"pepper",
    )
    .expect("eval");

    assert_eq!(res.total_merchandise_discount_minor, 7_000 + 4_000 + 3_333);
}

#[test]
fn flag_exclude_sale_and_catalog_materializer_respects_stack_toggle() {
    let lines = vec![
        mk_line("sale_item", 50_000, None, 1, None, true),
        mk_line("full_item", 50_000, None, 1, None, false),
    ];
    let ctx = mk_ctx(lines, Vec::new());
    let mut p = mk_agg("FULLONLY10", PromotionLane::OrderBasket, StackingMode::Stackable, 10, CalcKind::Percentage, TargetType::Order, 0, 1_000);
    p.promotion.bitmask = PromoBitmask::EXCLUDE_SALE;

    let res = evaluate_promotions_pipeline(
        &ctx,
        &[p.clone()],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        b"pepper",
    )
    .expect("eval");

    // 10% applies ONLY to full_item (50_000 -> 5_000 off), NOT sale_item!
    assert_eq!(res.total_merchandise_discount_minor, 5_000);

    // Materializer test
    let mut cat_p = mk_agg("CAT20", PromotionLane::LineCatalog, StackingMode::Stackable, 10, CalcKind::Percentage, TargetType::Items, 0, 2_000);
    cat_p.promotion.stack_with_catalog_promos = false;
    let rows = materialize_catalog_discounts_for_variants(
        &cat_p.promotion.shop_id,
        "web",
        "INR",
        &[("var_1".to_string(), 100_000)],
        &cat_p,
        1_000,
    );
    assert_eq!(rows.len(), 1);
    let r = rows.first().expect("row");
    assert_eq!(r.discounted_unit_minor, 80_000);
    assert!(!r.stack_with_cart_promos);
}
