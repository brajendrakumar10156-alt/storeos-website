//! TDD test suite for India GST Sec 15(3)(a)/(b) HSN buckets, multi-seller `CostBearer` splits,
//! two-level partial return proration, post-promo `StrategyRuleSet`, and OCC conflict guards.
#![allow(clippy::expect_used)]

use crate::engine_calc::evaluate_promotions_pipeline;
use crate::engine_gst_split::{
    attribute_seller_cost_bearer, compute_gst_hsn_discounts, prorate_return_reversal,
};
use crate::engine_rules::EvalWorkingLine;
use crate::engine_strategy::evaluate_post_promo_strategy_rules;
use crate::errors::PromotionModuleError;
use crate::migrations::apply_migrations;
use crate::models::{
    CalcKind, CostBearer, DocumentKind, GstDiscountMode, PromotionAggregate,
    StoreStrategyRuleRecord,
};
use crate::models_eval::{HsnGstDiscountShare, LineDiscountDelta};
use crate::models_inputs::{
    PromotionEvalContext, PromotionLineInput, PromotionPaymentInput, ReturnItemQtyInput,
};
use crate::repository::PromotionRepository;
use crate::test_sqlite::{owner_ctx, sample_promo_agg, SqliteTestStore};
use futures::executor::block_on;
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::extensions::{
    CartLineSnapshot, CartSnapshot, CourierRateView, PaymentOptionView, StrategyAction,
    StrategyCondition, StrategyMatchMode, StrategyRuleKind,
};
use storeos_kernel::types::{
    CartId, CurrencyCode, CustomerId, EngineError, Paise, PromotionId, ShopId, StrategyRuleId,
};

fn mk_line(
    id: &str,
    hsn: &str,
    gst_ppm: i64,
    unit_price: i64,
    qty: i64,
    seller: Option<&str>,
) -> PromotionLineInput {
    PromotionLineInput {
        line_id: id.to_string(),
        product_id: format!("prod_{id}"),
        variant_id: format!("var_{id}"),
        seller_id: seller.map(ToString::to_string),
        product_type_id: None,
        category_ids: Vec::new(),
        collection_ids: Vec::new(),
        tag_ids: Vec::new(),
        hsn_code: Some(hsn.to_string()),
        gst_rate_ppm: gst_ppm,
        is_discountable: true,
        is_giftcard: false,
        is_b2b_negotiated: false,
        has_materialized_catalog_discount: false,
        catalog_stacks_with_cart: true,
        compare_at_unit_minor: None,
        unit_price_minor: unit_price,
        tax_inclusive_unit_minor: None,
        quantity: qty,
        weight_grams: 100,
        volume_cm3: 100,
        free_shipping_ineligible: false,
    }
}

fn mk_promo(
    shop: &ShopId,
    code: &str,
    seller: Option<&str>,
    bearer: CostBearer,
    shared_plat_bps: u16,
    calc: CalcKind,
    val_bps: (i64, u16),
) -> PromotionAggregate {
    sample_promo_agg(shop, code, seller, bearer, shared_plat_bps, calc, val_bps)
}

#[test]
fn gst_sec_15_3_a_vs_15_3_b_exact_hsn_bucket_allocation() {
    let l1 = mk_line("l1", "610910", 120_000, 50_000, 1, None);
    let l2 = mk_line("l2", "851712", 180_000, 100_000, 1, None);
    let pid = PromotionId::new();
    let adjs = vec![
        LineDiscountDelta {
            line_id: "l1".to_string(),
            seller_id: None,
            promotion_id: pid.clone(),
            payable_discount_minor: 5_600,
            ex_tax_discount_minor: 5_000,
            discounted_qty: 1,
            free_shipping_granted: false,
        },
        LineDiscountDelta {
            line_id: "l2".to_string(),
            seller_id: None,
            promotion_id: pid,
            payable_discount_minor: 11_800,
            ex_tax_discount_minor: 10_000,
            discounted_qty: 1,
            free_shipping_granted: false,
        },
    ];
    let lines = vec![l1, l2];

    let pre = compute_gst_hsn_discounts(GstDiscountMode::PreSupplySec153a, &adjs, &lines, true)
        .expect("15(3)(a)");
    assert_eq!(pre.pre_supply_hsn_discounts.len(), 2);
    assert_eq!(pre.post_tax_cash_discount_minor, 0);
    assert_eq!(pre.pre_supply_hsn_discounts.first().expect("h0").hsn_code, "610910");
    assert_eq!(pre.pre_supply_hsn_discounts.first().expect("h0").discount_minor, 5_000);
    assert_eq!(pre.pre_supply_hsn_discounts.get(1).expect("h1").hsn_code, "851712");
    assert_eq!(pre.pre_supply_hsn_discounts.get(1).expect("h1").discount_minor, 10_000);

    let post = compute_gst_hsn_discounts(GstDiscountMode::PostSupplyCash153b, &adjs, &lines, true)
        .expect("15(3)(b)");
    assert!(post.pre_supply_hsn_discounts.is_empty());
    assert_eq!(post.post_tax_cash_discount_minor, 5_600 + 11_800);
}

#[test]
fn multi_seller_pre_scoping_and_cost_bearer_shared_splits_sum_exact() {
    let shop = ShopId::new();
    let l_a = mk_line("a", "6109", 120_000, 50_000, 1, Some("seller_A"));
    let l_b = mk_line("b", "8517", 180_000, 50_000, 1, Some("seller_B"));
    let ctx = PromotionEvalContext {
        shop_id: shop.as_str().to_string(),
        order_or_cart_id: "cart_split".to_string(),
        order_group_id: Some("grp_1".to_string()),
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
        customer_identity_hmac: None,
        rto_risk_score: 0,
        disable_promotions: false,
        locale: None,
        lines: vec![l_a, l_b],
        shipping_methods: Vec::new(),
        payment: None,
        entered_coupon_codes: Vec::new(),
        parked_coupon_codes: Vec::new(),
        visit_path: None,
    };

    // Seller-A scoped 20% promo must ONLY discount Seller A (10_000), never Seller B!
    let p_seller_a = mk_promo(
        &shop,
        "SELLERA20",
        Some("seller_A"),
        CostBearer::Seller,
        0,
        CalcKind::Percentage,
        (0, 2_000),
    );
    let res = evaluate_promotions_pipeline(
        &ctx,
        &[p_seller_a],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        b"pep",
    )
    .expect("eval");
    assert_eq!(res.total_merchandise_discount_minor, 10_000);
    assert!(res.line_deltas.iter().all(|d| d.seller_id.as_deref() == Some("seller_A")));

    // Shared 50/50 split on odd amount 10_001 paise across Seller A (6_000) & Seller B (4_001)
    let pid = PromotionId::new();
    let shared_lines = vec![
        LineDiscountDelta {
            line_id: "la".to_string(),
            seller_id: Some("seller_A".to_string()),
            promotion_id: pid.clone(),
            payable_discount_minor: 6_000,
            ex_tax_discount_minor: 6_000,
            discounted_qty: 1,
            free_shipping_granted: false,
        },
        LineDiscountDelta {
            line_id: "lb".to_string(),
            seller_id: Some("seller_B".to_string()),
            promotion_id: pid,
            payable_discount_minor: 4_001,
            ex_tax_discount_minor: 4_001,
            discounted_qty: 1,
            free_shipping_granted: false,
        },
    ];
    let attr = attribute_seller_cost_bearer(CostBearer::Shared, 5_000, &shared_lines).expect("attr");
    assert_eq!(attr.total_discount_minor, 10_001);
    assert_eq!(attr.seller_cost_minor + attr.platform_cost_minor, 10_001);
    let sum_s: i64 = attr.seller_shares.iter().map(|s| s.seller_cost_minor).sum();
    let sum_p: i64 = attr.seller_shares.iter().map(|s| s.platform_cost_minor).sum();
    assert_eq!(sum_s, attr.seller_cost_minor);
    assert_eq!(sum_p, attr.platform_cost_minor);
}

#[test]
fn two_level_partial_return_proration_exhausts_exact_paise_with_zero_over_refund() {
    let pid = PromotionId::new();
    let claimed = vec![LineDiscountDelta {
        line_id: "shirt".to_string(),
        seller_id: Some("seller_A".to_string()),
        promotion_id: pid,
        payable_discount_minor: 10_001,
        ex_tax_discount_minor: 10_001,
        discounted_qty: 2,
        free_shipping_granted: false,
    }];
    let hsn = vec![HsnGstDiscountShare {
        hsn_code: "610910".to_string(),
        gst_rate_ppm: 120_000,
        discount_minor: 10_001,
    }];

    let r1 = prorate_return_reversal(
        &claimed,
        &hsn,
        CostBearer::Shared,
        5_000,
        &[ReturnItemQtyInput {
            line_id: "shirt".to_string(),
            seller_id: Some("seller_A".to_string()),
            quantity: 1,
        }],
        0,
        10_001,
    )
    .expect("ret1");
    assert_eq!(r1.total_reversed_minor, 5_001);
    assert_eq!(r1.seller_reversed_minor + r1.platform_reversed_minor, 5_001);

    let r2 = prorate_return_reversal(
        &claimed,
        &hsn,
        CostBearer::Shared,
        5_000,
        &[ReturnItemQtyInput {
            line_id: "shirt".to_string(),
            seller_id: Some("seller_A".to_string()),
            quantity: 1,
        }],
        r1.total_reversed_minor,
        10_001,
    )
    .expect("ret2");
    assert_eq!(r2.total_reversed_minor, 5_000);
    assert_eq!(r1.total_reversed_minor + r2.total_reversed_minor, 10_001);

    // Extra return after full exhaustion -> 0 (zero over-refund!)
    let r3 = prorate_return_reversal(
        &claimed,
        &hsn,
        CostBearer::Shared,
        5_000,
        &[ReturnItemQtyInput {
            line_id: "shirt".to_string(),
            seller_id: Some("seller_A".to_string()),
            quantity: 1,
        }],
        10_001,
        10_001,
    )
    .expect("ret3");
    assert_eq!(r3.total_reversed_minor, 0);
}

#[test]
fn store_strategy_rules_post_promo_subtotal_and_occ_version_conflict() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 100)).expect("migrate");
    let shop = ShopId::new();
    let ctx = owner_ctx(shop);
    let sid = StrategyRuleId::new();

    let cond_json = serde_json::to_string(&vec![StrategyCondition::SubtotalGtePaise {
        amount: 60_000,
    }])
    .expect("c");
    let act_json = serde_json::to_string(&StrategyAction::FreeCourierId { courier_id: None })
        .expect("a");

    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO store_strategy_rules (
            id, shop_id, name, rule_kind, match_mode, conditions_json,
            extended_ast_json, action_json, priority, is_active, version,
            created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, 'Free courier >=60k', 'DELIVERY_CUSTOMIZATION', 'ALL', ?, NULL, ?, 1, 1, 1, 100, 100, NULL)",
        vec![
            sid.as_str().into(),
            (&ctx.shop_id).into(),
            cond_json.into(),
            act_json.into(),
        ],
    )]))
    .expect("ins");

    // Stale version=99 OCC update returns 0 rows_affected -> Conflict!
    let res = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "UPDATE store_strategy_rules SET priority = 5, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ?",
        vec![(&ctx.shop_id).into(), sid.as_str().into(), 99_i64.into()],
    )]))
    .expect("upd");
    assert_eq!(res.first().expect("r").rows_affected, 0);
    let err: EngineError = PromotionModuleError::Conflict {
        message: format!("OCC stale version for StoreStrategyRule '{sid}'"),
    }
    .into();
    assert!(matches!(err, EngineError::Conflict { .. }));

    let rules: Vec<StoreStrategyRuleRecord> =
        block_on(PromotionRepository::list_active_strategy_rules(&store, &ctx.shop_id))
            .expect("list");
    assert_eq!(rules.len(), 1);
    let line = mk_line("l1", "6109", 120_000, 75_000, 1, None);
    let eval_ctx = PromotionEvalContext {
        shop_id: ctx.shop_id.as_str().to_string(),
        order_or_cart_id: "c1".to_string(),
        order_group_id: None,
        document_kind: DocumentKind::Checkout,
        recalculate_shipping_promotions: true,
        sales_channel_id: Some("web".to_string()),
        country_code: Some("IN".to_string()),
        province_code: None,
        postal_code: None,
        currency_code: CurrencyCode::INR,
        fx_snapshot: None,
        eval_time_ms: 1_765_000_000_000,
        timezone_offset_secs: 19_800,
        customer_id: None,
        customer_group_ids: Vec::new(),
        company_id: None,
        is_staff: false,
        completed_orders_count: 0,
        days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0,
        customer_identity_hmac: Some("id1".to_string()),
        rto_risk_score: 0,
        disable_promotions: false,
        locale: None,
        lines: vec![line.clone()],
        shipping_methods: Vec::new(),
        payment: Some(PromotionPaymentInput {
            method_kind: "cod".to_string(),
            ..Default::default()
        }),
        entered_coupon_codes: Vec::new(),
        parked_coupon_codes: Vec::new(),
        visit_path: None,
    };
    let promo = mk_promo(
        &ctx.shop_id,
        "SAVE20K",
        None,
        CostBearer::Seller,
        0,
        CalcKind::Fixed,
        (20_000, 0),
    );
    let promo_res = evaluate_promotions_pipeline(
        &eval_ctx,
        &[promo],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        b"pep",
    )
    .expect("eval");
    // Post-promo subtotal = 75_000 - 20_000 = 55_000 (< 60_000!), so free courier rule must NOT trigger!
    assert_eq!(promo_res.post_promo_subtotal_minor, 55_000);

    let cart_snap = CartSnapshot {
        cart_id: CartId::new(),
        subtotal: Paise(75_000),
        pincode: Some("400001".to_string()),
        lines: vec![CartLineSnapshot {
            sku: "SKU-1".to_string(),
            variant_id: None,
            qty: 1,
            unit_price: Paise(75_000),
        }],
    };
    let wl = vec![EvalWorkingLine {
        input: &line,
        base_line_total_minor: 75_000,
        running_total_minor: promo_res.post_promo_subtotal_minor,
        tax_inclusive_total_minor: 75_000,
        remaining_buy_qty: 1,
        remaining_target_qty: 1,
    }];
    let mut pay_opts = vec![PaymentOptionView {
        id: "cod".to_string(),
        label: "COD".to_string(),
        is_cod: true,
        advance_cod_min_pct: None,
        fee: Paise(0),
    }];
    let mut rates_discounted = vec![CourierRateView {
        id: "delhivery".to_string(),
        label: "Air".to_string(),
        fee: Paise(9_900),
    }];
    let _ = evaluate_post_promo_strategy_rules(
        &ctx,
        &eval_ctx,
        promo_res.post_promo_subtotal_minor,
        &cart_snap,
        &wl,
        &rules,
        &mut pay_opts,
        &mut rates_discounted,
    );
    assert_eq!(rates_discounted.first().expect("rate").fee, Paise(9_900));

    // Without promo (subtotal 75_000 >= 60_000), FreeCourierId drops fee to 0!
    let mut rates_full = vec![CourierRateView {
        id: "delhivery".to_string(),
        label: "Air".to_string(),
        fee: Paise(9_900),
    }];
    let _ = evaluate_post_promo_strategy_rules(
        &ctx,
        &eval_ctx,
        75_000,
        &cart_snap,
        &wl,
        &rules,
        &mut pay_opts,
        &mut rates_full,
    );
    assert_eq!(rates_full.first().expect("rate2").fee, Paise(0));
    let _ = StrategyMatchMode::All;
    let _ = StrategyRuleKind::DeliveryCustomization;
}
