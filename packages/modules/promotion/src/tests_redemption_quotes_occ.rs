//! TDD test suite for Task 9 (Part 1): atomic D1 race OCC abort, idempotent release,
//! guest fail-closed claim, and split-order deduplication + cancel vs return budget restore toggle.
#![allow(clippy::expect_used)]

use crate::crud_campaigns::CampaignCrudOps;
use crate::crud_promotions::PromotionCrudOps;
use crate::migrations::apply_migrations;
use crate::models::{
    BudgetType, CalcKind, CostBearer, DocumentKind, ExclusiveScope, GstDiscountMode,
    PaymentOfferMismatchPolicy, PickerMode, PromoBitmask, PromoStatus, PromoType, PromotionLane,
    RedemptionStatus, ReversalKind, SelectionStrategy, StackingMode, TargetSelection, TargetType,
};
use crate::models_eval::{LineDiscountDelta, RejectionCode};
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput, ReturnItemQtyInput};
use crate::models_requests::{
    ClaimCheckoutPromoItem, ClaimCheckoutRequest, CreateApplicationMethodInput,
    CreateCampaignRequest, CreatePromotionFullRequest, ReverseRedemptionRequest,
    UpsertBudgetRequest,
};
use crate::redemption_ops::RedemptionOps;
use crate::repository::PromotionRepository;
use crate::service::PromotionService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use serde_json::Value;
use std::cell::Cell;
use std::collections::HashMap;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{CampaignId, CurrencyCode, EngineError, PromotionId, ShopId};

fn setup_race_store() -> RaceSqlStore {
    let inner = SqliteTestStore::new();
    block_on(apply_migrations(&inner, 100)).expect("mig");
    RaceSqlStore {
        inner,
        pre_batch_sql: std::cell::RefCell::new(None),
        armed: Cell::new(false),
    }
}

fn promo_req(code: Option<&str>, campaign_id: Option<CampaignId>, auto: bool) -> CreatePromotionFullRequest {
    CreatePromotionFullRequest {
        seller_id: None,
        campaign_id,
        code: code.map(ToString::to_string),
        promo_type: PromoType::Standard,
        status: Some(PromoStatus::Active),
        is_automatic: auto,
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
        usage_limit: Some(50),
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
            target_type: TargetType::Order,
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

fn line_share(pid: &PromotionId, lid: &str, seller: Option<&str>, disc: i64, qty: i64) -> String {
    serde_json::to_string(&vec![LineDiscountDelta {
        line_id: lid.to_string(),
        seller_id: seller.map(ToString::to_string),
        promotion_id: pid.clone(),
        payable_discount_minor: disc,
        ex_tax_discount_minor: disc,
        discounted_qty: qty,
        free_shipping_granted: false,
    }])
    .expect("json")
}

#[test]
fn concurrent_checkout_race_aborts_last_budget_cleanly_via_race_sql_store() {
    let store = setup_race_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);

    let (camp, budget_opt) = block_on(CampaignCrudOps::create_campaign(
        &store,
        &sink,
        &owner,
        CreateCampaignRequest {
            seller_id: None,
            name: "Limited 1".to_string(),
            description: None,
            campaign_identifier: "RACE1".to_string(),
            restore_budget_on_return: true,
            starts_at_ms: None,
            ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Usage,
                currency_code: None,
                allow_fx_conversion: false,
                attribute_key: None,
                limit_minor: Some(1),
                limit_per_attr_minor: None,
            }),
            metadata: Value::Null,
        },
        1_000,
    ))
    .expect("camp");
    let budget = budget_opt.expect("budget");
    let agg = block_on(PromotionCrudOps::create_promotion_full(
        &store, &sink, &owner, promo_req(Some("RACE1"), Some(camp.id), false), b"pep", 1_100,
    ))
    .expect("promo");

    store.arm_once(SqlStmt::new(
        "UPDATE campaign_budgets SET used_minor = 1, version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&budget.id).into()],
    ));

    let res = block_on(RedemptionOps::claim_promotions_for_checkout(
        &store,
        &sink,
        &sf,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_loser".to_string(),
            order_group_id: None,
            customer_id: None,
            customer_identity_raw: Some("buyer@example.com".to_string()),
            card_alias_hmac: None,
            currency_code: "INR".to_string(),
            items: vec![ClaimCheckoutPromoItem {
                promotion_id: agg.promotion.id.clone(),
                promotion_code: Some("RACE1".to_string()),
                claimed_discount_minor: 5_000,
                seller_cost_minor: 5_000,
                platform_cost_minor: 0,
                fx_rate_ppm: 1_000_000,
                seller_shares_json: "[]".to_string(),
                hsn_gst_shares_json: "[]".to_string(),
                line_shares_json: line_share(&agg.promotion.id, "l1", None, 5_000, 1),
                quote_id: None,
            }],
        },
        b"pep",
        2_000,
    ));
    assert!(matches!(res, Err(EngineError::Conflict { .. } | EngineError::Validation { .. })));

    let refreshed = block_on(PromotionRepository::get_promotion_aggregate(&store, &shop, &agg.promotion.id))
        .expect("get")
        .expect("some");
    assert_eq!(refreshed.promotion.usage_claims_count, 0);
    assert_eq!(store.inner.count_rows("promotion_redemptions", &shop), 0);
}

#[test]
fn release_claimed_promotions_is_idempotent_zero_double_decrement() {
    let store = setup_race_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);

    let (camp, _) = block_on(CampaignCrudOps::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "Rel Camp".to_string(), description: None,
            campaign_identifier: "REL_C".to_string(), restore_budget_on_return: true,
            starts_at_ms: None, ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Spend, currency_code: Some("INR".to_string()),
                allow_fx_conversion: false, attribute_key: None,
                limit_minor: Some(50_000), limit_per_attr_minor: None,
            }),
            metadata: Value::Null,
        },
        1_000,
    ))
    .expect("camp");
    let agg = block_on(PromotionCrudOps::create_promotion_full(
        &store, &sink, &owner, promo_req(Some("REL1"), Some(camp.id.clone()), false), b"pep", 1_100,
    ))
    .expect("promo");

    block_on(RedemptionOps::claim_promotions_for_checkout(
        &store, &sink, &sf,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_rel".to_string(), order_group_id: None,
            customer_id: None, customer_identity_raw: Some("a@b.in".to_string()),
            card_alias_hmac: None, currency_code: "INR".to_string(),
            items: vec![ClaimCheckoutPromoItem {
                promotion_id: agg.promotion.id.clone(), promotion_code: Some("REL1".to_string()),
                claimed_discount_minor: 5_000, seller_cost_minor: 5_000, platform_cost_minor: 0,
                fx_rate_ppm: 1_000_000, seller_shares_json: "[]".to_string(),
                hsn_gst_shares_json: "[]".to_string(),
                line_shares_json: line_share(&agg.promotion.id, "l1", None, 5_000, 1),
                quote_id: None,
            }],
        },
        b"pep", 1_200,
    ))
    .expect("claim");

    assert_eq!(block_on(RedemptionOps::release_or_revoke_promotions(&store, &sink, &owner, "cart_rel", 1_300)).expect("rel1"), 1);
    assert_eq!(block_on(RedemptionOps::release_or_revoke_promotions(&store, &sink, &owner, "cart_rel", 1_400)).expect("rel2"), 0);

    let (_, b_after) = block_on(PromotionRepository::get_campaign_with_budget(&store, &shop, &camp.id)).expect("c").expect("s");
    assert_eq!(b_after.expect("b").used_minor, 0);
    let p_after = block_on(PromotionRepository::get_promotion_aggregate(&store, &shop, &agg.promotion.id)).expect("p").expect("s");
    assert_eq!(p_after.promotion.usage_claims_count, 0);
}

#[test]
fn guest_first_order_preview_hints_softly_and_checkout_claim_fails_closed() {
    let store = setup_race_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf_guest = storefront_ctx(shop.clone(), None);

    let mut req = promo_req(Some("WELCOME10"), None, true);
    req.bitmask = PromoBitmask::FIRST_ORDER;
    req.per_customer_limit = Some(1);
    let agg = block_on(PromotionCrudOps::create_promotion_full(&store, &sink, &owner, req, b"pep", 1_000)).expect("p");

    let eval_ctx = PromotionEvalContext {
        shop_id: shop.as_str().to_string(), order_or_cart_id: "guest_cart".to_string(),
        order_group_id: None, document_kind: DocumentKind::Cart, recalculate_shipping_promotions: true,
        sales_channel_id: Some("web".to_string()), country_code: Some("IN".to_string()),
        province_code: None, postal_code: None, currency_code: CurrencyCode::INR, fx_snapshot: None,
        eval_time_ms: 2_000, timezone_offset_secs: 19_800, customer_id: None,
        customer_group_ids: Vec::new(), company_id: None, is_staff: false, completed_orders_count: 0,
        days_since_last_completed_order: None, lifetime_paid_spend_minor: 0,
        customer_identity_hmac: None, rto_risk_score: 0, disable_promotions: false, locale: None,
        lines: vec![PromotionLineInput {
            line_id: "l1".to_string(), product_id: "p1".to_string(), variant_id: "v1".to_string(),
            seller_id: None, product_type_id: None, category_ids: Vec::new(), collection_ids: Vec::new(),
            tag_ids: Vec::new(), hsn_code: Some("6109".to_string()), gst_rate_ppm: 120_000,
            is_discountable: true, is_giftcard: false, is_b2b_negotiated: false,
            has_materialized_catalog_discount: false, catalog_stacks_with_cart: true,
            compare_at_unit_minor: None, unit_price_minor: 50_000, tax_inclusive_unit_minor: None,
            quantity: 1, weight_grams: 100, volume_cm3: 100, free_shipping_ineligible: false,
        }],
        shipping_methods: Vec::new(), payment: None,
        entered_coupon_codes: vec!["NOPE999".to_string()], parked_coupon_codes: Vec::new(), visit_path: None,
    };

    let preview = block_on(PromotionService::evaluate_cart_authoritative(
        &store, &sf_guest, &eval_ctx, &HashMap::new(), None, b"pep",
    ))
    .expect("preview");
    assert!(preview.applied_promotions.is_empty());
    assert!(preview.preview_hints.iter().any(|h| h.requires_customer_identity));
    assert!(preview.diagnostics.iter().all(|d| d.rejection_code == RejectionCode::PromotionNotApplicable));

    let claim_err = block_on(RedemptionOps::claim_promotions_for_checkout(
        &store, &sink, &sf_guest,
        ClaimCheckoutRequest {
            order_or_cart_id: "guest_cart".to_string(), order_group_id: None,
            customer_id: None, customer_identity_raw: None, card_alias_hmac: None,
            currency_code: "INR".to_string(),
            items: vec![ClaimCheckoutPromoItem {
                promotion_id: agg.promotion.id, promotion_code: Some("WELCOME10".to_string()),
                claimed_discount_minor: 5_000, seller_cost_minor: 5_000, platform_cost_minor: 0,
                fx_rate_ppm: 1_000_000, seller_shares_json: "[]".to_string(),
                hsn_gst_shares_json: "[]".to_string(), line_shares_json: "[]".to_string(), quote_id: None,
            }],
        },
        b"pep", 2_100,
    ));
    assert!(matches!(claim_err, Err(EngineError::Validation { .. })));
}

#[test]
fn split_order_group_dedup_and_cancel_vs_return_budget_restore_toggle() {
    let store = setup_race_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);

    let (camp, _) = block_on(CampaignCrudOps::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "No Restore".to_string(), description: None,
            campaign_identifier: "NOREST".to_string(), restore_budget_on_return: false,
            starts_at_ms: None, ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Spend, currency_code: Some("INR".to_string()),
                allow_fx_conversion: false, attribute_key: None,
                limit_minor: Some(50_000), limit_per_attr_minor: None,
            }),
            metadata: Value::Null,
        },
        1_000,
    ))
    .expect("camp");

    let mut req = promo_req(Some("SPLIT20"), Some(camp.id.clone()), false);
    req.cost_bearer = CostBearer::Shared;
    req.shared_platform_bps = 5_000;
    let agg = block_on(PromotionCrudOps::create_promotion_full(&store, &sink, &owner, req, b"pep", 1_100)).expect("p");
    let shares_json = serde_json::to_string(&vec![
        LineDiscountDelta {
            line_id: "la".to_string(), seller_id: Some("seller_A".to_string()), promotion_id: agg.promotion.id.clone(),
            payable_discount_minor: 6_000, ex_tax_discount_minor: 6_000, discounted_qty: 2, free_shipping_granted: false,
        },
        LineDiscountDelta {
            line_id: "lb".to_string(), seller_id: Some("seller_B".to_string()), promotion_id: agg.promotion.id.clone(),
            payable_discount_minor: 4_000, ex_tax_discount_minor: 4_000, discounted_qty: 1, free_shipping_granted: false,
        },
    ])
    .expect("s");

    let claim_req = ClaimCheckoutRequest {
        order_or_cart_id: "ord_group_cart".to_string(), order_group_id: Some("og_999".to_string()),
        customer_id: None, customer_identity_raw: Some("split@in.co".to_string()),
        card_alias_hmac: None, currency_code: "INR".to_string(),
        items: vec![ClaimCheckoutPromoItem {
            promotion_id: agg.promotion.id.clone(), promotion_code: Some("SPLIT20".to_string()),
            claimed_discount_minor: 10_000, seller_cost_minor: 5_000, platform_cost_minor: 5_000,
            fx_rate_ppm: 1_000_000, seller_shares_json: "[]".to_string(),
            hsn_gst_shares_json: "[]".to_string(), line_shares_json: shares_json, quote_id: None,
        }],
    };
    let c1 = block_on(RedemptionOps::claim_promotions_for_checkout(&store, &sink, &sf, claim_req.clone(), b"pep", 1_200)).expect("c1");
    let c2 = block_on(RedemptionOps::claim_promotions_for_checkout(&store, &sink, &sf, claim_req, b"pep", 1_250)).expect("c2");
    assert_eq!(c1.first().expect("r1").id, c2.first().expect("r2").id);

    let committed = block_on(RedemptionOps::commit_claimed_promotions(&store, &sink, &owner, "ord_group_cart", "ord_1", 1_300)).expect("commit");
    assert_eq!(committed.first().expect("cm").status, RedemptionStatus::Committed);

    let rev_cancel = block_on(RedemptionOps::reverse_or_cancel_redemption(
        &store, &sink, &owner,
        ReverseRedemptionRequest {
            redemption_id: committed.first().expect("r").id.clone(), reversal_id: "cancel_b".to_string(),
            reversal_kind: ReversalKind::PreDispatchCancel, seller_id: Some("seller_B".to_string()),
            returned_items: vec![ReturnItemQtyInput { line_id: "lb".to_string(), seller_id: Some("seller_B".to_string()), quantity: 1 }],
        },
        1_400,
    ))
    .expect("cancel b");
    assert!(rev_cancel.budget_restored);
    assert_eq!(rev_cancel.reversed_discount_minor, 4_000);

    let rev_ret = block_on(RedemptionOps::reverse_or_cancel_redemption(
        &store, &sink, &owner,
        ReverseRedemptionRequest {
            redemption_id: committed.first().expect("r").id.clone(), reversal_id: "ret_a1".to_string(),
            reversal_kind: ReversalKind::PostDeliveryReturn, seller_id: Some("seller_A".to_string()),
            returned_items: vec![ReturnItemQtyInput { line_id: "la".to_string(), seller_id: Some("seller_A".to_string()), quantity: 1 }],
        },
        1_500,
    ))
    .expect("ret a");
    assert!(!rev_ret.budget_restored);
    assert_eq!(rev_ret.reversed_discount_minor, 3_000);

    let (_, b_end) = block_on(PromotionRepository::get_campaign_with_budget(&store, &shop, &camp.id)).expect("g").expect("s");
    assert_eq!(b_end.expect("b").used_minor, 6_000);
}
