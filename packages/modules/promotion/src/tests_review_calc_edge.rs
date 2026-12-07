//! TDD Cluster 2 tests (C1, C5, C6, I3, I4, Minor #3/#5):
//! Batch code eval & hold checks, `is_tax_inclusive` sync in BuyGet/SetBundle/TieredSlab,
//! Priority/ExclusiveScope L4-L5 & shipping recalc guard, SetBundle fixed/disjoint/gross,
//! TieredSlab FX & Amount recursion, EveryNth, MIN_MARGIN_GUARD, multi-line AST target,
//! single-winner PaymentOffer, seller shipping scoping, `free_shipping_granted`, & multi-`*` wildcard.
#![allow(clippy::expect_used)]

use crate::code_batch_ops::CodeBatchOps;
use crate::engine_bundles::{apply_buy_get_promo, apply_set_bundle_promo};
use crate::engine_calc::evaluate_promotions_pipeline;
use crate::engine_rules::EvalWorkingLine;
use crate::engine_rules_pred::wildcard_match;
use crate::engine_slabs::apply_tiered_slab_promo;
use crate::migrations::apply_migrations;
use crate::models::{
    CalcKind, CostBearer, DocumentKind, ExclusiveScope, PromoBitmask, PromoType, PromotionLane,
    PromotionSetGroupDto, PromotionTierSlabDto, SelectionStrategy, SetDiscountScope,
    SetPackagerKey, SetSorterKey, SlabCalcKind, SlabKind, StackingMode, TargetSelection,
    TargetType,
};
use crate::models_inputs::{
    PromoFxSnapshot, PromotionEvalContext, PromotionLineInput, PromotionPaymentInput,
    PromotionShippingInput,
};
use crate::models_requests::CreateCodeBatchRequest;
use crate::models_rules::{RuleAstNode, RuleOp, RulePredicate};
use crate::service::PromotionService;
use crate::test_sqlite::{
    owner_ctx, sample_create_promo_req, sample_promo_agg, storefront_ctx, RecordingEventSink,
    SqliteTestStore,
};
use futures::executor::block_on;
use rust_decimal::Decimal;
use std::collections::HashMap;
use storeos_currency::CurrencyRateFactorDto;
use storeos_kernel::types::{
    CartId, CurrencyCode, PromotionSetGroupId, PromotionTierSlabId, SecretString, ShopId,
};

fn mk_line(id: &str, price: i64, inc_unit: Option<i64>, qty: i64, cat: &str, seller: Option<&str>) -> PromotionLineInput {
    PromotionLineInput {
        line_id: id.into(),
        product_id: format!("prod_{id}"),
        variant_id: format!("var_{id}"),
        seller_id: seller.map(ToString::to_string),
        product_type_id: None,
        category_ids: vec![cat.into()],
        collection_ids: vec![],
        tag_ids: vec![],
        hsn_code: Some("610910".into()),
        gst_rate_ppm: 120_000,
        is_discountable: true,
        is_giftcard: false,
        is_b2b_negotiated: false,
        has_materialized_catalog_discount: false,
        catalog_stacks_with_cart: true,
        compare_at_unit_minor: None,
        unit_price_minor: price,
        tax_inclusive_unit_minor: inc_unit,
        quantity: qty,
        weight_grams: 200,
        volume_cm3: 400,
        free_shipping_ineligible: false,
    }
}

fn mk_ctx(shop: &ShopId, cart_id: &str, lines: Vec<PromotionLineInput>) -> PromotionEvalContext {
    PromotionEvalContext {
        shop_id: shop.as_str().into(),
        order_or_cart_id: cart_id.into(),
        order_group_id: None,
        document_kind: DocumentKind::Cart,
        recalculate_shipping_promotions: true,
        sales_channel_id: Some("web".into()),
        country_code: Some("IN".into()),
        province_code: Some("MH".into()),
        postal_code: Some("400001".into()),
        currency_code: CurrencyCode::INR,
        fx_snapshot: None,
        eval_time_ms: 2_000,
        timezone_offset_secs: 19_800,
        customer_id: None,
        customer_group_ids: vec![],
        company_id: None,
        is_staff: false,
        completed_orders_count: 0,
        days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0,
        customer_identity_hmac: None,
        rto_risk_score: 0,
        disable_promotions: false,
        locale: None,
        lines,
        shipping_methods: vec![],
        payment: None,
        entered_coupon_codes: vec![],
        parked_coupon_codes: vec![],
        visit_path: None,
    }
}

fn to_wl<'a>(lines: &'a [PromotionLineInput]) -> Vec<EvalWorkingLine<'a>> {
    lines
        .iter()
        .map(|l| EvalWorkingLine {
            input: l,
            base_line_total_minor: l.unit_price_minor * l.quantity,
            running_total_minor: l.unit_price_minor * l.quantity,
            tax_inclusive_total_minor: l.tax_inclusive_unit_minor.unwrap_or(l.unit_price_minor) * l.quantity,
            remaining_buy_qty: l.quantity,
            remaining_target_qty: l.quantity,
        })
        .collect()
}

#[test]
fn batch_coupon_resolves_and_enforces_cart_hold_in_authoritative_eval() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("mig");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);
    let master = SecretString::new("0123456789abcdef0123456789abcdef");

    let mut req = sample_create_promo_req(
        "BAT", PromotionLane::OrderBasket, CostBearer::Seller, 0, false, CalcKind::Fixed, (1_500, 0),
    );
    req.code = None;
    req.is_automatic = false;
    let agg = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, req, b"pep", 1_100))
        .expect("promo");
    let batch = block_on(CodeBatchOps::generate_code_batch(
        &store, &sink, &owner,
        CreateCodeBatchRequest {
            promotion_id: agg.promotion.id.clone(), pattern: "BAT-%s%s%d%d".into(),
            requested_count: 1, per_code_usage_limit: 1, hold_ttl_ms: 60_000,
        },
        b"pep", &master, 1_200,
    ))
    .expect("batch");
    let raw = block_on(CodeBatchOps::export_batch_codes_unsealed(&store, &owner, &batch.id, &master, 10, 0))
        .expect("exp").pop().expect("1").1;

    // Hold code on cart_A
    block_on(CodeBatchOps::hold_batch_code_for_cart(
        &store, &sink, &sf, &agg.promotion.id, &raw, "cart_A", 60_000, b"pep", 1_500,
    ))
    .expect("hold");

    let mut ctx_a = mk_ctx(&shop, "cart_A", vec![mk_line("l1", 10_000, None, 1, "shirts", None)]);
    ctx_a.entered_coupon_codes = vec![raw.clone()];
    let res_a = block_on(PromotionService::evaluate_cart_authoritative(
        &store, &sf, &ctx_a, &HashMap::new(), None, b"pep",
    ))
    .expect("eval A");
    assert_eq!(res_a.total_merchandise_discount_minor, 1_500, "cart A batch coupon must apply");

    let mut ctx_b = mk_ctx(&shop, "cart_B", vec![mk_line("l1", 10_000, None, 1, "shirts", None)]);
    ctx_b.entered_coupon_codes = vec![raw];
    let res_b = block_on(PromotionService::evaluate_cart_authoritative(
        &store, &sf, &ctx_b, &HashMap::new(), None, b"pep",
    ))
    .expect("eval B");
    assert_eq!(res_b.total_merchandise_discount_minor, 0, "cart B must not use code held by cart A");
}

#[test]
fn tax_inclusive_syncs_across_ex_tax_buyget_setbundle_and_tiered_slab() {
    let shop = ShopId::new();
    // 10_000 net + 12% GST = 11_200 tax-inclusive per item, qty 2 -> 20_000 net, 22_400 inc.
    let lines = vec![mk_line("l1", 10_000, Some(11_200), 2, "shirts", None)];
    let ctx = mk_ctx(&shop, CartId::new().as_str(), lines.clone());

    let mut p_ex = sample_promo_agg(&shop, "EX10", None, CostBearer::Seller, 0, CalcKind::Percentage, (0, 1_000));
    p_ex.promotion.lane = PromotionLane::LineCatalog;
    p_ex.promotion.is_automatic = true;
    p_ex.promotion.is_tax_inclusive = false;

    let mut p_slab = sample_promo_agg(&shop, "SLAB50", None, CostBearer::Seller, 0, CalcKind::TieredSlab, (0, 0));
    p_slab.promotion.lane = PromotionLane::OrderBasket;
    p_slab.promotion.promo_type = PromoType::TieredScheme;
    p_slab.promotion.is_automatic = true;
    p_slab.promotion.is_tax_inclusive = true;
    p_slab.tier_slabs = vec![PromotionTierSlabDto {
        id: PromotionTierSlabId::new(), promotion_id: p_slab.promotion.id.clone(), currency_code: None,
        slab_kind: SlabKind::Quantity, min_val: 1, max_val: None, calc_kind: SlabCalcKind::PercentBps,
        value: 5_000, free_variant_id: None, is_recursive: false, apply_recursion_over: 0,
        recurse_every_qty: 0, round_free_qty: true, sort_order: 1,
    }];

    let res = evaluate_promotions_pipeline(&ctx, &[p_ex, p_slab], &HashMap::new(), &HashMap::new(), &HashMap::new(), b"p")
        .expect("pipe");
    // Step 1 (ex-tax 10%): -2_000 ex = -2_240 gross eq -> remaining ex=18_000, remaining inc=20_160.
    // Step 2 (inc 50%): 50% of 20_160 = 10_080 inc payable (ex=9_000), leaving ex=9_000!
    assert_eq!(res.post_promo_subtotal_minor, 9_000);
    assert_eq!(res.applied_promotions.len(), 2);
    assert_eq!(
        res.applied_promotions.get(1).expect("p2").payable_discount_minor,
        10_080
    );

    // Also direct BuyGet with is_tax_inclusive=true must clamp/decrement inclusive, NOT ex-tax!
    let mut bogo = sample_promo_agg(&shop, "BG", None, CostBearer::Seller, 0, CalcKind::Fixed, (11_200, 0));
    bogo.promotion.promo_type = PromoType::BuyGet;
    bogo.promotion.is_tax_inclusive = true;
    bogo.app_method.as_mut().expect("am").buy_rules_min_quantity = Some(1);
    bogo.app_method.as_mut().expect("am").apply_to_quantity = Some(1);
    let mut wl = to_wl(&lines);
    let out = apply_buy_get_promo(&ctx, &bogo, &mut wl).expect("bogo");
    assert_eq!(out.total_payable_discount_minor, 11_200);
    assert_eq!(out.total_ex_tax_discount_minor, 10_000);
    assert_eq!(wl.first().expect("w0").tax_inclusive_total_minor, 11_200);
    assert_eq!(wl.first().expect("w0").running_total_minor, 10_000);
}

#[test]
fn exclusive_priority_strategy_l4_default_scope_and_recalc_shipping_false() {
    let shop = ShopId::new();
    let mut ctx = mk_ctx(&shop, "c1", vec![mk_line("l1", 10_000, None, 1, "shirts", None)]);
    ctx.shipping_methods = vec![PromotionShippingInput {
        shipping_method_id: "sm1".into(), shipping_option_id: None, courier_id: None,
        seller_id: None, amount_minor: 5_000, tax_inclusive_amount_minor: None,
    }];

    // Stackable prio=20 (-1_000) vs Priority Exclusive prio=5 (-8_000): Prio 20 MUST win!
    let mut stack = sample_promo_agg(&shop, "ST20", None, CostBearer::Seller, 0, CalcKind::Fixed, (1_000, 0));
    stack.promotion.is_automatic = true;
    stack.promotion.priority = 20;

    let mut excl_low = sample_promo_agg(&shop, "EX5", None, CostBearer::Seller, 0, CalcKind::Fixed, (8_000, 0));
    excl_low.promotion.is_automatic = true;
    excl_low.promotion.stacking_mode = StackingMode::Exclusive;
    excl_low.promotion.exclusive_scope = ExclusiveScope::SameLaneOnly;
    excl_low.promotion.selection_strategy = SelectionStrategy::Priority;
    excl_low.promotion.priority = 5;

    // L4 Exclusive with default MerchandiseLanes1To3 scope MUST compete and win in L4!
    let mut ship_ex = sample_promo_agg(&shop, "SH", None, CostBearer::Seller, 0, CalcKind::Fixed, (3_000, 0));
    ship_ex.promotion.is_automatic = true;
    ship_ex.promotion.lane = PromotionLane::Shipping;
    ship_ex.promotion.stacking_mode = StackingMode::Exclusive;
    ship_ex.promotion.exclusive_scope = ExclusiveScope::MerchandiseLanes1To3;
    ship_ex.app_method.as_mut().expect("am").target_type = TargetType::ShippingMethods;

    let res = evaluate_promotions_pipeline(
        &ctx, &[stack, excl_low, ship_ex.clone()], &HashMap::new(), &HashMap::new(), &HashMap::new(), b"p",
    )
    .expect("eval");
    assert_eq!(res.total_merchandise_discount_minor, 1_000, "lower Priority exclusive must not beat higher Priority stackable");
    assert_eq!(res.total_shipping_discount_minor, 3_000, "L4 exclusive with Merch1To3 scope must not be dropped");

    // GlobalSitewide Shipping promo must NOT run when recalculate_shipping_promotions=false
    ship_ex.promotion.exclusive_scope = ExclusiveScope::GlobalSitewide;
    ctx.recalculate_shipping_promotions = false;
    let res2 = evaluate_promotions_pipeline(
        &ctx, &[ship_ex], &HashMap::new(), &HashMap::new(), &HashMap::new(), b"p",
    )
    .expect("eval2");
    assert_eq!(res2.total_shipping_discount_minor, 0);
}

#[test]
fn set_bundle_fixed_disjoint_units_price_gross_and_slab_fx_amount_recursive() {
    let shop = ShopId::new();
    // Same category item qty=1 priced 10_000 net / 11_200 gross: two overlapping groups MUST NOT reuse same unit!
    let single_line = vec![mk_line("l1", 10_000, Some(11_200), 1, "shirts", None)];
    let ctx1 = mk_ctx(&shop, "c_set", single_line.clone());
    let mut agg_overlap = sample_promo_agg(&shop, "SET1", None, CostBearer::Seller, 0, CalcKind::Fixed, (1_000, 0));
    agg_overlap.promotion.promo_type = PromoType::SetBundle;
    let pid = agg_overlap.promotion.id.clone();
    agg_overlap.set_groups = vec![
        PromotionSetGroupDto {
            id: PromotionSetGroupId::new(), promotion_id: pid.clone(), group_key: "g1".into(),
            packager_key: SetPackagerKey::Count, sorter_key: SetSorterKey::PriceAsc, min_value: 1,
            discount_scope: SetDiscountScope::WholeSet, filter_rules: None, sort_order: 1,
        },
        PromotionSetGroupDto {
            id: PromotionSetGroupId::new(), promotion_id: pid.clone(), group_key: "g2".into(),
            packager_key: SetPackagerKey::PriceUnitGross, sorter_key: SetSorterKey::PriceAsc, min_value: 11_000,
            discount_scope: SetDiscountScope::WholeSet, filter_rules: None, sort_order: 2,
        },
    ];
    let mut wl1 = to_wl(&single_line);
    let out1 = apply_set_bundle_promo(&ctx1, &agg_overlap, &mut wl1).expect("overlap");
    assert_eq!(out1.total_payable_discount_minor, 0, "two set groups cannot consume the same 1 unit twice");

    // Two distinct lines matching g1 + g2: Fixed(1_000) across WHOLE set must total 1_000, NOT 2_000!
    let two_lines = vec![
        mk_line("l1", 10_000, Some(11_200), 1, "shirts", None),
        mk_line("l2", 10_000, Some(11_200), 1, "jeans", None),
    ];
    let mut wl2 = to_wl(&two_lines);
    let out2 = apply_set_bundle_promo(&ctx1, &agg_overlap, &mut wl2).expect("2 lines");
    assert_eq!(out2.total_payable_discount_minor, 1_000, "Fixed set discount must allocate once across set, not per line");

    // TieredSlab USD -> INR FX + Amount recursive freebies
    let mut ctx_fx = mk_ctx(&shop, "c_fx", vec![mk_line("l1", 17_000, None, 1, "shirts", None)]);
    ctx_fx.fx_snapshot = Some(PromoFxSnapshot {
        base_currency: CurrencyCode::USD,
        rates: vec![CurrencyRateFactorDto {
            currency: CurrencyCode::INR,
            to_factor: Decimal::new(85, 0),
            from_factor: Decimal::new(1, 0) / Decimal::new(85, 0),
        }],
        expires_at_ms: i64::MAX,
    });
    let mut slab_fx = sample_promo_agg(&shop, "SLFX", None, CostBearer::Seller, 0, CalcKind::TieredSlab, (0, 0));
    slab_fx.promotion.promo_type = PromoType::TieredScheme;
    slab_fx.promotion.allow_fx_conversion = true;
    slab_fx.tier_slabs = vec![PromotionTierSlabDto {
        id: PromotionTierSlabId::new(), promotion_id: slab_fx.promotion.id.clone(),
        currency_code: Some("USD".into()), slab_kind: SlabKind::Amount, min_val: 100, max_val: None,
        calc_kind: SlabCalcKind::FreeQty, value: 1, free_variant_id: Some("gift_1".into()),
        is_recursive: true, apply_recursion_over: 100, recurse_every_qty: 100,
        round_free_qty: true, sort_order: 1,
    }];
    let mut wl_fx = to_wl(&ctx_fx.lines);
    let mut stock = HashMap::new();
    stock.insert("gift_1".into(), 10);
    // 17_000 INR / 85 = 200 USD (min=100, over=100, every=100 -> 1 + (200-100)/100 = 2 gifts!)
    let out_fx = apply_tiered_slab_promo(&ctx_fx, &slab_fx, &mut wl_fx, &stock).expect("fx slab");
    assert_eq!(out_fx.gift_recommendations.first().map(|g| g.granted_qty), Some(2));
}

#[test]
fn every_nth_min_margin_multi_line_ast_payment_single_winner_and_wildcard() {
    let shop = ShopId::new();
    // 1. EveryNth=2 on 3 items priced 1_000 each -> 50% off ONLY 1 unit (2nd unit) = 500
    let lines_nth = vec![mk_line("l1", 1_000, None, 3, "shirts", None)];
    let ctx_nth = mk_ctx(&shop, "c_nth", lines_nth);
    let mut p_nth = sample_promo_agg(&shop, "NTH2", None, CostBearer::Seller, 0, CalcKind::Percentage, (0, 5_000));
    p_nth.promotion.is_automatic = true;
    p_nth.promotion.lane = PromotionLane::LineCatalog;
    p_nth.app_method.as_mut().expect("am").target_selection = TargetSelection::EveryNth;
    p_nth.app_method.as_mut().expect("am").apply_every_nth = Some(2);
    let res_nth = evaluate_promotions_pipeline(&ctx_nth, &[p_nth], &HashMap::new(), &HashMap::new(), &HashMap::new(), b"p").expect("nth");
    assert_eq!(res_nth.total_merchandise_discount_minor, 500, "EveryNth(2) on qty 3 must discount 1 unit = 500");

    // 2. MIN_MARGIN_GUARD (floor 8_000 on 10_000 item -> max discount 2_000 even if promo says 5_000)
    let mut p_margin = sample_promo_agg(&shop, "MG", None, CostBearer::Seller, 0, CalcKind::Fixed, (5_000, 0));
    p_margin.promotion.is_automatic = true;
    p_margin.promotion.bitmask = PromoBitmask::MIN_MARGIN_GUARD;
    p_margin.app_method.as_mut().expect("am").margin_kind = Some("MIN_UNIT_MINOR".into());
    p_margin.app_method.as_mut().expect("am").margin_value = 8_000;
    let ctx_m = mk_ctx(&shop, "c_m", vec![mk_line("m1", 10_000, None, 1, "shirts", None)]);
    let res_m = evaluate_promotions_pipeline(&ctx_m, &[p_margin], &HashMap::new(), &HashMap::new(), &HashMap::new(), b"p").expect("m");
    assert_eq!(res_m.total_merchandise_discount_minor, 2_000);

    // 3. Multi-line All [Has(shirts), Has(jeans)] on [shirts, jeans, shoes] -> excludes shoes!
    let lines_ast = vec![
        mk_line("s", 10_000, None, 1, "shirts", None),
        mk_line("j", 10_000, None, 1, "jeans", None),
        mk_line("x", 10_000, None, 1, "shoes", None),
    ];
    let ctx_ast = mk_ctx(&shop, "c_ast", lines_ast);
    let mut p_ast = sample_promo_agg(&shop, "BUNDLE_SJ", None, CostBearer::Seller, 0, CalcKind::Percentage, (0, 1_000));
    p_ast.promotion.is_automatic = true;
    p_ast.app_method.as_mut().expect("am").target_type = TargetType::Items;
    p_ast.promotion.rule_ast = Some(RuleAstNode::All {
        children: vec![
            RuleAstNode::Predicate(RulePredicate::LineHasCategory { op: RuleOp::In, ids: vec!["shirts".into()] }),
            RuleAstNode::Predicate(RulePredicate::LineHasCategory { op: RuleOp::In, ids: vec!["jeans".into()] }),
        ],
    });
    let res_ast = evaluate_promotions_pipeline(&ctx_ast, &[p_ast], &HashMap::new(), &HashMap::new(), &HashMap::new(), b"p").expect("ast");
    assert_eq!(res_ast.total_merchandise_discount_minor, 2_000, "must exclude shoes line!");
    assert!(!res_ast.line_deltas.iter().any(|d| d.line_id == "x"));

    // 4. Two Stackable PaymentOffers -> single winner; seller shipping + partial free_shipping_granted=false + wildcard
    let mut pay_ctx = mk_ctx(&shop, "c_pay", vec![mk_line("s1", 10_000, None, 1, "shirts", Some("sel_1"))]);
    pay_ctx.payment = Some(PromotionPaymentInput { method_kind: "upi".into(), ..Default::default() });
    pay_ctx.shipping_methods = vec![
        PromotionShippingInput { shipping_method_id: "sm1".into(), shipping_option_id: None, courier_id: None, seller_id: Some("sel_1".into()), amount_minor: 1_000, tax_inclusive_amount_minor: None },
        PromotionShippingInput { shipping_method_id: "sm2".into(), shipping_option_id: None, courier_id: None, seller_id: Some("sel_2".into()), amount_minor: 1_000, tax_inclusive_amount_minor: None },
    ];
    let mut pay1 = sample_promo_agg(&shop, "P1", None, CostBearer::Platform, 0, CalcKind::Fixed, (500, 0));
    pay1.promotion.lane = PromotionLane::PaymentOffer;
    pay1.promotion.is_automatic = true;
    pay1.promotion.priority = 20;
    let mut pay2 = sample_promo_agg(&shop, "P2", None, CostBearer::Platform, 0, CalcKind::Fixed, (1_000, 0));
    pay2.promotion.lane = PromotionLane::PaymentOffer;
    pay2.promotion.is_automatic = true;
    pay2.promotion.priority = 10;
    let mut ship_s1 = sample_promo_agg(&shop, "SS1", Some("sel_1"), CostBearer::Seller, 0, CalcKind::Fixed, (1_000, 0));
    ship_s1.promotion.lane = PromotionLane::Shipping;
    ship_s1.promotion.is_automatic = true;
    ship_s1.app_method.as_mut().expect("am").target_type = TargetType::ShippingMethods;
    let res_p = evaluate_promotions_pipeline(&pay_ctx, &[pay1, pay2, ship_s1], &HashMap::new(), &HashMap::new(), &HashMap::new(), b"p").expect("pay");
    let l5_cnt = res_p.applied_promotions.iter().filter(|a| a.lane == PromotionLane::PaymentOffer).count();
    assert_eq!(l5_cnt, 1, "L5 PaymentOffer must pick single winner cleanly");
    assert_eq!(res_p.total_payment_discount_minor, 1_000);
    assert_eq!(res_p.total_shipping_discount_minor, 1_000, "seller_id=sel_1 must only discount sm1");
    assert!(!res_p.applied_promotions.iter().find(|a| a.lane == PromotionLane::Shipping).expect("sh").free_shipping_granted, "sm2 still costs 1_000 -> free_shipping_granted must be false");
    assert!(wildcard_match("/sale/*/flash*", "/sale/diwali/flash-20"));
}
