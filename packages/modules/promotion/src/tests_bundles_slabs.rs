//! TDD test suite for `BuyXGetY`, `PromotionSetGroup` (`Horizontal`/`Vertical`), recursive `TieredSlab`,
//! and stock-bounded `AutoGift` evaluation.
#![allow(clippy::expect_used)]

use crate::engine_bundles::{
    apply_buy_get_promo, apply_set_bundle_promo, apply_tiered_slab_promo,
    build_auto_gift_recommendation,
};
use crate::engine_rules::EvalWorkingLine;
use crate::models::{
    AllocationKind, CalcKind, CostBearer, DocumentKind, ExclusiveScope, GstDiscountMode,
    PaymentOfferMismatchPolicy, PickerMode, PromoBitmask, PromoStatus, PromoType,
    PromotionAggregate, PromotionAppMethodRecord, PromotionLane, PromotionRecord,
    PromotionRuleRecord, PromotionSetGroupDto, PromotionTierSlabDto, RuleMatchPolicy, RuleScope,
    SelectionStrategy, SetDiscountScope, SetPackagerKey, SetSorterKey, SlabCalcKind, SlabKind,
    StackingMode, TargetSelection, TargetType,
};
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput};
use crate::models_rules::{LineFilterSpec, RuleAstNode, RulePredicate};
use serde_json::Value;
use std::collections::HashMap;
use storeos_kernel::types::{
    CartId, CurrencyCode, PromotionAppMethodId, PromotionId, PromotionRuleId,
    PromotionSetGroupId, PromotionTierSlabId, ShopId,
};

fn line_item(id: &str, price: i64, qty: i64, cat: &str) -> PromotionLineInput {
    PromotionLineInput {
        line_id: id.to_string(),
        product_id: format!("prod_{id}"),
        variant_id: format!("var_{id}"),
        seller_id: None,
        product_type_id: None,
        category_ids: vec![cat.to_string()],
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
        weight_grams: 100,
        volume_cm3: 100,
        free_shipping_ineligible: false,
    }
}

fn to_working<'a>(lines: &'a [PromotionLineInput]) -> Vec<EvalWorkingLine<'a>> {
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

fn dummy_ctx(lines: Vec<PromotionLineInput>) -> PromotionEvalContext {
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
        customer_id: None,
        customer_group_ids: Vec::new(),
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
        shipping_methods: Vec::new(),
        payment: None,
        entered_coupon_codes: Vec::new(),
        parked_coupon_codes: Vec::new(),
        visit_path: None,
    }
}

fn base_agg(promo_type: PromoType) -> PromotionAggregate {
    let pid = PromotionId::new();
    let shop = ShopId::new();
    PromotionAggregate {
        promotion: PromotionRecord {
            id: pid.clone(),
            shop_id: shop.clone(),
            seller_id: None,
            campaign_id: None,
            code: Some("BUNDLE".to_string()),
            promo_type,
            status: PromoStatus::Active,
            is_automatic: true,
            is_tax_inclusive: false,
            gst_discount_mode: GstDiscountMode::PreSupplySec153a,
            lane: PromotionLane::BundleSetBuyGet,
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
            calc_kind: CalcKind::Percentage,
            target_type: TargetType::Items,
            allocation: Some(AllocationKind::Each),
            target_selection: TargetSelection::CheapestFirst,
            value_minor: 0,
            rate_bps: 10_000,
            max_discount_minor: None,
            currency_code: Some("INR".to_string()),
            apply_every_nth: None,
            apply_to_quantity: Some(1),
            max_quantity: Some(1),
            buy_rules_min_quantity: Some(1),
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
fn buy_get_reserves_non_target_first_and_prevents_double_dip() {
    // Cart has:
    // - L1: shirt (1000) qty 1 [matches buy ONLY]
    // - L2: tee (500) qty 1 [matches BOTH buy (all apparel) AND target (tee)]
    // Buy 1 apparel -> get 1 tee 100% free. Non-target L1 MUST be reserved as Buy unit so L2 remains free!
    let lines = vec![
        line_item("shirt", 100_000, 1, "shirts"),
        line_item("tee", 50_000, 1, "tees"),
    ];
    let ctx = dummy_ctx(lines);
    let mut wl = to_working(&ctx.lines);
    let mut agg = base_agg(PromoType::BuyGet);
    let pid = agg.promotion.id.clone();
    agg.rules = vec![
        PromotionRuleRecord {
            id: PromotionRuleId::new(),
            promotion_id: pid.clone(),
            scope: RuleScope::BuyRule,
            match_policy: RuleMatchPolicy::All,
            attribute: "category_id".to_string(),
            operator: "IN".to_string(),
            values: vec!["shirts".to_string(), "tees".to_string()],
            description: None,
        },
        PromotionRuleRecord {
            id: PromotionRuleId::new(),
            promotion_id: pid.clone(),
            scope: RuleScope::TargetRule,
            match_policy: RuleMatchPolicy::All,
            attribute: "category_id".to_string(),
            operator: "IN".to_string(),
            values: vec!["tees".to_string()],
            description: None,
        },
    ];

    let out = apply_buy_get_promo(&ctx, &agg, &mut wl).expect("bogo 1");
    assert_eq!(out.total_payable_discount_minor, 50_000);
    assert_eq!(out.line_deltas.first().expect("delta").line_id, "tee");

    // Second BOGO on same working cart must NOT double-count already consumed units!
    let out2 = apply_buy_get_promo(&ctx, &agg, &mut wl).expect("bogo 2");
    assert_eq!(out2.total_payable_discount_minor, 0);
}

#[test]
fn set_group_horizontal_vs_vertical_picker_modes() {
    // Group A (shirts): prices 100_000, 60_000; Group B (jeans): prices 80_000, 30_000 (1 of each needed => 2 sets).
    // Apply 100% off up to max_quantity=2 items sorted cheapest-first (`target_selection = CheapestFirst`):
    // - HORIZONTAL pools all 4 set items [30k, 60k, 80k, 100k] -> picks 2 cheapest globally: 30k + 60k = 90_000!
    // - VERTICAL picks max_quantity=1 per set -> set1 cheapest (80k,100k => 80k) + set2 cheapest (30k,60k => 30k) OR first 2 items of each set!
    let lines = vec![
        line_item("sh1", 100_000, 1, "shirts"),
        line_item("sh2", 60_000, 1, "shirts"),
        line_item("jn1", 80_000, 1, "jeans"),
        line_item("jn2", 30_000, 1, "jeans"),
    ];
    let ctx = dummy_ctx(lines);
    let mut wl_h = to_working(&ctx.lines);
    let mut agg = base_agg(PromoType::SetBundle);
    let pid = agg.promotion.id.clone();
    agg.app_method.as_mut().expect("am").max_quantity = Some(2);
    agg.set_groups = vec![
        PromotionSetGroupDto {
            id: PromotionSetGroupId::new(),
            promotion_id: pid.clone(),
            group_key: "shirts".to_string(),
            packager_key: SetPackagerKey::Count,
            sorter_key: SetSorterKey::PriceDesc,
            min_value: 1,
            discount_scope: SetDiscountScope::WholeSet,
            filter_rules: Some(RuleAstNode::Predicate(RulePredicate::LineHasCategory {
                op: crate::models_rules::RuleOp::In,
                ids: vec!["shirts".to_string()],
            })),
            sort_order: 1,
        },
        PromotionSetGroupDto {
            id: PromotionSetGroupId::new(),
            promotion_id: pid,
            group_key: "jeans".to_string(),
            packager_key: SetPackagerKey::Count,
            sorter_key: SetSorterKey::PriceDesc,
            min_value: 1,
            discount_scope: SetDiscountScope::WholeSet,
            filter_rules: Some(RuleAstNode::FilterGoods {
                filter: LineFilterSpec {
                    category_ids: vec!["jeans".to_string()],
                    ..Default::default()
                },
                aggregate: crate::models_rules::FilterAggregate::Count,
                op: crate::models_rules::RuleOp::Gte,
                values: vec![1],
            }),
            sort_order: 2,
        },
    ];

    agg.app_method.as_mut().expect("am").picker_mode = PickerMode::Horizontal;
    let out_h = apply_set_bundle_promo(&ctx, &agg, &mut wl_h).expect("horizontal");
    assert_eq!(out_h.total_payable_discount_minor, 90_000);

    // Vertical: max_quantity = 1 per set (Set 1: sh1 100k + jn1 80k -> cheapest = 80k; Set 2: sh2 60k + jn2 30k -> cheapest = 30k => 110k)
    let mut wl_v = to_working(&ctx.lines);
    let am = agg.app_method.as_mut().expect("am");
    am.picker_mode = PickerMode::Vertical;
    am.max_quantity = Some(1);
    let out_v = apply_set_bundle_promo(&ctx, &agg, &mut wl_v).expect("vertical");
    assert_eq!(out_v.total_payable_discount_minor, 110_000);
}

#[test]
fn tiered_slab_rate_override_and_recursive_free_qty() {
    // 1. Recursive FREE_QTY: min_val=4, apply_recursion_over=2, recurse_every_qty=2, value=1 free item
    //    For qty=6: ((6 - 2) / 2) * 1 = 2 free items (since apply_recursion_over (2) != min_val (4)).
    let lines = vec![line_item("pen", 10_000, 6, "stationery")];
    let ctx = dummy_ctx(lines);
    let mut wl = to_working(&ctx.lines);
    let mut agg = base_agg(PromoType::TieredScheme);
    let pid = agg.promotion.id.clone();
    agg.app_method.as_mut().expect("am").calc_kind = CalcKind::TieredSlab;
    agg.tier_slabs = vec![PromotionTierSlabDto {
        id: PromotionTierSlabId::new(),
        promotion_id: pid.clone(),
        currency_code: Some("INR".to_string()),
        slab_kind: SlabKind::Quantity,
        min_val: 4,
        max_val: None,
        calc_kind: SlabCalcKind::FreeQty,
        value: 1,
        free_variant_id: Some("var_gift_pen".to_string()),
        is_recursive: true,
        apply_recursion_over: 2,
        recurse_every_qty: 2,
        round_free_qty: true,
        sort_order: 1,
    }];
    let mut stock = HashMap::from([("var_gift_pen".to_string(), 10)]);
    let out = apply_tiered_slab_promo(&ctx, &agg, &mut wl, &stock).expect("recursive slab");
    assert_eq!(out.gift_recommendations.len(), 1);
    assert_eq!(out.gift_recommendations.first().expect("g").granted_qty, 2);

    // 2. RATE override slab: qty=6 priced down from 10_000 -> fixed unit rate 7_500 => 6 * 2_500 = 15_000 off!
    let mut wl2 = to_working(&ctx.lines);
    agg.tier_slabs = vec![PromotionTierSlabDto {
        id: PromotionTierSlabId::new(),
        promotion_id: pid,
        currency_code: Some("INR".to_string()),
        slab_kind: SlabKind::Quantity,
        min_val: 5,
        max_val: None,
        calc_kind: SlabCalcKind::Rate,
        value: 7_500,
        free_variant_id: None,
        is_recursive: false,
        apply_recursion_over: 0,
        recurse_every_qty: 0,
        round_free_qty: true,
        sort_order: 1,
    }];
    stock.clear();
    let out_rate = apply_tiered_slab_promo(&ctx, &agg, &mut wl2, &stock).expect("rate slab");
    assert_eq!(out_rate.total_payable_discount_minor, 15_000);
}

#[test]
fn auto_gift_caps_or_skips_when_stock_insufficient() {
    let lines = vec![line_item("dress", 150_000, 1, "apparel")];
    let wl = to_working(&lines);
    let mut agg = base_agg(PromoType::AutoGift);
    let am = agg.app_method.as_mut().expect("am");
    am.target_type = TargetType::GiftItem;
    am.gift_variant_id = Some("var_pouch".to_string());
    am.gift_qty = 2;

    let low_stock = HashMap::from([("var_pouch".to_string(), 1)]);
    let capped = build_auto_gift_recommendation(&agg, &wl, &low_stock).expect("capped to 1");
    assert_eq!(capped.requested_qty, 2);
    assert_eq!(capped.granted_qty, 1);

    let zero_stock = HashMap::from([("var_pouch".to_string(), 0)]);
    assert!(build_auto_gift_recommendation(&agg, &wl, &zero_stock).is_none());
}
