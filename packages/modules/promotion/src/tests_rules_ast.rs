//! TDD test suite for Rule AST, temporal `chrono`, customer/payment predicates, strategy rules, & bundles.
#![allow(clippy::expect_used)]

use crate::engine_rules::{evaluate_promotion_eligibility, EvalWorkingLine};
use crate::engine_strategy::evaluate_post_promo_strategy_rules;
use crate::models::{
    CostBearer, DocumentKind, ExclusiveScope, GstDiscountMode, PaymentOfferMismatchPolicy,
    PromoBitmask, PromoStatus, PromoType, PromotionAggregate, PromotionLane, PromotionRecord,
    SelectionStrategy, StackingMode, StoreStrategyRuleRecord,
};
use crate::models_inputs::{
    PromotionEvalContext, PromotionLineInput, PromotionPaymentInput,
};
use crate::models_rules::{FilterAggregate, LineFilterSpec, RuleAstNode, RuleOp, RulePredicate};
use crate::test_sqlite::owner_ctx;
use serde_json::Value;
use storeos_kernel::extensions::{
    CartLineSnapshot, CartSnapshot, CourierRateView, PaymentOptionView, StrategyAction,
    StrategyCondition, StrategyMatchMode, StrategyRuleKind,
};
use storeos_kernel::types::{
    CartId, CurrencyCode, CustomerId, Paise, PromotionId, ShopId, StrategyRuleId,
};

fn base_line(id: &str, price: i64, qty: i64, cats: &[&str], seller: Option<&str>) -> PromotionLineInput {
    PromotionLineInput {
        line_id: id.to_string(),
        product_id: format!("prod_{id}"),
        variant_id: format!("var_{id}"),
        seller_id: seller.map(ToString::to_string),
        product_type_id: None,
        category_ids: cats.iter().map(|s| (*s).to_string()).collect(),
        collection_ids: Vec::new(),
        tag_ids: Vec::new(),
        hsn_code: Some("610910".to_string()),
        gst_rate_ppm: 120_000,
        is_discountable: true,
        is_giftcard: false,
        is_b2b_negotiated: false,
        has_materialized_catalog_discount: false,
        catalog_stacks_with_cart: true,
        compare_at_unit_minor: None,
        unit_price_minor: price,
        tax_inclusive_unit_minor: None,
        quantity: qty,
        weight_grams: 200,
        volume_cm3: 500,
        free_shipping_ineligible: false,
    }
}

fn working<'a>(lines: &'a [PromotionLineInput]) -> Vec<EvalWorkingLine<'a>> {
    lines
        .iter()
        .map(|l| {
            let tot = l.unit_price_minor * l.quantity;
            EvalWorkingLine {
                input: l,
                base_line_total_minor: tot,
                running_total_minor: tot,
                tax_inclusive_total_minor: l.tax_inclusive_unit_minor.unwrap_or(l.unit_price_minor) * l.quantity,
                remaining_buy_qty: l.quantity,
                remaining_target_qty: l.quantity,
            }
        })
        .collect()
}

fn base_ctx(lines: Vec<PromotionLineInput>) -> PromotionEvalContext {
    PromotionEvalContext {
        shop_id: ShopId::new().as_str().to_string(),
        order_or_cart_id: CartId::new().as_str().to_string(),
        order_group_id: None,
        document_kind: DocumentKind::Cart,
        recalculate_shipping_promotions: true,
        sales_channel_id: Some("web".to_string()),
        country_code: Some("IN".to_string()),
        province_code: Some("MH".to_string()),
        postal_code: Some("400001".to_string()),
        currency_code: CurrencyCode::INR,
        fx_snapshot: None,
        eval_time_ms: 1_765_000_000_000,
        timezone_offset_secs: 19_800,
        customer_id: Some(CustomerId::new()),
        customer_group_ids: vec!["vip".to_string()],
        company_id: None,
        is_staff: false,
        completed_orders_count: 0,
        days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0,
        customer_identity_hmac: Some("id_hmac_1".to_string()),
        rto_risk_score: 20,
        disable_promotions: false,
        locale: Some("en-IN".to_string()),
        lines,
        shipping_methods: Vec::new(),
        payment: None,
        entered_coupon_codes: Vec::new(),
        parked_coupon_codes: Vec::new(),
        visit_path: None,
    }
}

fn promo_with_ast(ast: RuleAstNode) -> PromotionAggregate {
    PromotionAggregate {
        promotion: PromotionRecord {
            id: PromotionId::new(),
            shop_id: ShopId::new(),
            seller_id: None,
            campaign_id: None,
            code: Some("TEST".to_string()),
            promo_type: PromoType::Standard,
            status: PromoStatus::Active,
            is_automatic: true,
            is_tax_inclusive: false,
            gst_discount_mode: GstDiscountMode::PreSupplySec153a,
            lane: PromotionLane::OrderBasket,
            stacking_mode: StackingMode::Stackable,
            exclusive_scope: ExclusiveScope::MerchandiseLanes1To3,
            selection_strategy: SelectionStrategy::BestCustomerValue,
            priority: 10,
            prevent_combination: false,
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
            rule_ast: Some(ast),
            metadata: Value::Null,
            version: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
        },
        campaign_budget: None,
        campaign_restore_on_return: false,
        app_method: None,
        rules: Vec::new(),
        set_groups: Vec::new(),
        tier_slabs: Vec::new(),
    }
}

#[test]
fn ast_boolean_xor_not_match_all_and_filter_goods() {
    let lines = vec![
        base_line("l1", 60_000, 2, &["shirts"], Some("s1")),
        base_line("l2", 40_000, 1, &["jeans"], Some("s2")),
    ];
    let wl = working(&lines);
    let mut ctx = base_ctx(lines.clone());
    ctx.customer_group_ids = vec!["vip".to_string()];

    // Xor: (group=vip) XOR (orders >= 5) -> 1 true => true! Adding orders=5 makes BOTH true -> XOR false!
    let ast = RuleAstNode::All {
        children: vec![
            RuleAstNode::Xor {
                children: vec![
                    RuleAstNode::Predicate(RulePredicate::CustomerGroupIn {
                        group_ids: vec!["vip".to_string()],
                    }),
                    RuleAstNode::Predicate(RulePredicate::CustomerCompletedOrders {
                        op: RuleOp::Gte,
                        values: vec![5],
                    }),
                ],
            },
            RuleAstNode::Not {
                child: Box::new(RuleAstNode::Predicate(RulePredicate::LineHasSeller {
                    op: RuleOp::In,
                    seller_ids: vec!["blocked_seller".to_string()],
                })),
            },
            RuleAstNode::MatchAllLineItems {
                min_should_match: 0,
                predicate: Box::new(RuleAstNode::Predicate(RulePredicate::LineMinQty { min_qty: 1 })),
            },
            RuleAstNode::FilterGoods {
                filter: LineFilterSpec {
                    category_ids: vec!["shirts".to_string()],
                    ..Default::default()
                },
                aggregate: FilterAggregate::Subtotal,
                op: RuleOp::Gte,
                values: vec![120_000],
            },
        ],
    };

    let agg = promo_with_ast(ast);
    assert!(evaluate_promotion_eligibility(&ctx, &agg, 160_000, &wl).matched);
    ctx.completed_orders_count = 6;
    assert!(!evaluate_promotion_eligibility(&ctx, &agg, 160_000, &wl).matched);
}

#[test]
fn temporal_chrono_weekday_and_overnight_time_wraparound_uses_eval_timestamp() {
    let lines = vec![base_line("l1", 50_000, 1, &["shirts"], None)];
    let mut ctx = base_ctx(lines);
    let wl = working(&ctx.lines);
    // 2026-12-05T23:30:00+05:30 (Saturday ISO=6, 23:30 = 1410m): UTC = 2026-12-05T18:00:00Z = 1796493600s
    ctx.timezone_offset_secs = 19_800;
    ctx.eval_time_ms = 1_796_493_600_000;

    let ast = RuleAstNode::All {
        children: vec![
            RuleAstNode::Predicate(RulePredicate::WeekdayIn {
                iso_weekdays: vec![6, 7],
            }),
            // Overnight flash window 22:00 (1320) -> 04:00 (240)
            RuleAstNode::Predicate(RulePredicate::TimeOfDayBetween {
                from_min: 1320,
                to_min: 240,
            }),
        ],
    };
    let agg = promo_with_ast(ast);
    assert!(evaluate_promotion_eligibility(&ctx, &agg, 50_000, &wl).matched);

    // Move +12h to 2026-12-06 11:30 IST (Sunday daytime outside 22:00..04:00)
    ctx.eval_time_ms += 12 * 3_600 * 1_000;
    assert!(!evaluate_promotion_eligibility(&ctx, &agg, 50_000, &wl).matched);
}

#[test]
fn payment_bin_6_to_9_upi_vpa_source_and_emi_rules_ignore_client_bools() {
    let lines = vec![base_line("l1", 100_000, 1, &["elec"], None)];
    let mut ctx = base_ctx(lines);
    let wl = working(&ctx.lines);
    ctx.payment = Some(PromotionPaymentInput {
        method_kind: "upi".to_string(),
        card_bin: Some("41111122".to_string()),
        card_network: Some("Visa".to_string()),
        issuer_bank_code: Some("HDFC".to_string()),
        upi_app_name: Some("gpay".to_string()),
        upi_handle_suffix: Some("@okhdfcbank".to_string()),
        upi_source: Some("UpiCc".to_string()),
        emi_tenure_months: Some(6),
        gateway_fee_minor: 2000,
        ..Default::default()
    });

    let ast = RuleAstNode::All {
        children: vec![
            RuleAstNode::Predicate(RulePredicate::PaymentIsPrepaid { expected: true }),
            RuleAstNode::Predicate(RulePredicate::PaymentBinPrefixIn {
                prefixes: vec!["41111122".to_string()],
            }),
            RuleAstNode::Predicate(RulePredicate::PaymentUpiHandleIn {
                handles: vec!["@okhdfcbank".to_string()],
            }),
            RuleAstNode::Predicate(RulePredicate::PaymentUpiSourceIn {
                sources: vec!["UpiCc".to_string()],
            }),
            RuleAstNode::Predicate(RulePredicate::PaymentEmiTenureIn { months: vec![6, 12] }),
        ],
    };
    let agg = promo_with_ast(ast);
    assert!(evaluate_promotion_eligibility(&ctx, &agg, 100_000, &wl).matched);

    // COD must NEVER evaluate prepaid true!
    ctx.payment.as_mut().expect("pay").method_kind = "cod".to_string();
    assert!(!evaluate_promotion_eligibility(&ctx, &agg, 100_000, &wl).matched);
}

#[test]
fn customer_nth_order_lifetime_spend_winback_and_b2b_quote_block() {
    let lines = vec![base_line("l1", 80_000, 1, &["apparel"], None)];
    let mut ctx = base_ctx(lines);
    let wl = working(&ctx.lines);
    ctx.completed_orders_count = 3;
    ctx.lifetime_paid_spend_minor = 1_500_000;
    ctx.days_since_last_completed_order = Some(45);
    ctx.visit_path = Some("/vip-diwali/exclusive".to_string());

    let ast = RuleAstNode::All {
        children: vec![
            RuleAstNode::Predicate(RulePredicate::CustomerCompletedOrders {
                op: RuleOp::Between,
                values: vec![2, 5],
            }),
            RuleAstNode::Predicate(RulePredicate::CustomerLifetimeSpendMinor {
                op: RuleOp::Gte,
                values: vec![1_000_000],
            }),
            RuleAstNode::Predicate(RulePredicate::CustomerDaysSinceLastOrder {
                op: RuleOp::Gte,
                values: vec![30],
            }),
            RuleAstNode::Predicate(RulePredicate::VisitPathMatches {
                patterns: vec!["/vip-diwali/*".to_string()],
            }),
        ],
    };
    let agg = promo_with_ast(ast);
    assert!(evaluate_promotion_eligibility(&ctx, &agg, 80_000, &wl).matched);

    // Quote / RFP must fail hard when block_quotes_and_rfp = true!
    ctx.document_kind = DocumentKind::Quote;
    assert!(!evaluate_promotion_eligibility(&ctx, &agg, 80_000, &wl).matched);
}

#[test]
fn post_promo_strategy_rules_use_discounted_subtotal_for_cod_and_courier() {
    let shop = ShopId::new();
    let req_ctx = owner_ctx(shop.clone());
    let lines = vec![base_line("l1", 120_000, 1, &["apparel"], None)];
    let mut eval_ctx = base_ctx(lines);
    let wl = working(&eval_ctx.lines);
    eval_ctx.rto_risk_score = 72;

    let cart_snap = CartSnapshot {
        cart_id: CartId::new(),
        subtotal: Paise(120_000),
        pincode: Some("400001".to_string()),
        lines: vec![CartLineSnapshot {
            sku: "SKU-1".to_string(),
            variant_id: None,
            qty: 1,
            unit_price: Paise(120_000),
        }],
    };
    let rules = vec![
        StoreStrategyRuleRecord {
            id: StrategyRuleId::new(),
            shop_id: shop.clone(),
            name: "Require 20% advance COD for risky RTO".to_string(),
            rule_kind: StrategyRuleKind::PaymentCustomization,
            match_mode: StrategyMatchMode::All,
            conditions: vec![StrategyCondition::RtoScoreGte { min_score: 65 }],
            extended_ast: None,
            action: StrategyAction::RequireAdvanceCodPct { min_pct: 20 },
            priority: 10,
            is_active: true,
            version: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
        },
        StoreStrategyRuleRecord {
            id: StrategyRuleId::new(),
            shop_id: shop,
            name: "Free courier only if post-promo >= 100000".to_string(),
            rule_kind: StrategyRuleKind::DeliveryCustomization,
            match_mode: StrategyMatchMode::All,
            conditions: vec![StrategyCondition::SubtotalGtePaise { amount: 100_000 }],
            extended_ast: None,
            action: StrategyAction::FreeCourierId { courier_id: None },
            priority: 20,
            is_active: true,
            version: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
        },
    ];

    let mut payments = vec![PaymentOptionView {
        id: "cod".to_string(),
        label: "COD".to_string(),
        is_cod: true,
        advance_cod_min_pct: None,
        fee: Paise(4_900),
    }];
    let mut rates = vec![CourierRateView {
        id: "delhivery".to_string(),
        label: "Air".to_string(),
        fee: Paise(9_900),
    }];

    // Post-promo dropped 120_000 -> 80_000, so free courier rule must NOT trigger, while COD 20% advance DOES trigger!
    evaluate_post_promo_strategy_rules(
        &req_ctx,
        &eval_ctx,
        80_000,
        &cart_snap,
        &wl,
        &rules,
        &mut payments,
        &mut rates,
    );
    assert_eq!(payments.first().expect("cod").advance_cod_min_pct, Some(20));
    assert_eq!(rates.first().expect("rate").fee, Paise(9_900));
}
