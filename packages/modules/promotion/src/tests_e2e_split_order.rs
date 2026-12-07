//! Cross-module E2E (Part 2): Multi-seller split-order checkout claim, pre-dispatch cancel
//! with mandatory budget restore, and post-delivery partial return with restore toggle off.
#![allow(clippy::expect_used)]

use crate::migrations::apply_migrations as apply_promo_migrations;
use crate::models::{
    BudgetType, CalcKind, CostBearer, DocumentKind, PromotionLane, ReversalKind,
};
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput, ReturnItemQtyInput};
use crate::models_requests::{
    ClaimCheckoutPromoItem, ClaimCheckoutRequest, CreateCampaignRequest, ReverseRedemptionRequest,
    UpsertBudgetRequest,
};
use crate::repository::PromotionRepository;
use crate::service::PromotionService;
use crate::test_sqlite::{
    owner_ctx, sample_create_promo_req, storefront_ctx, RecordingEventSink, SqliteTestStore,
};
use futures::executor::block_on;
use serde_json::Value;
use std::collections::HashMap;
use storeos_kernel::types::{CurrencyCode, ShopId};

#[test]
fn e2e_multi_seller_split_order_partial_cancel_and_post_delivery_return() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);
    let now = 1_765_000_000_000_i64;
    block_on(apply_promo_migrations(&store, now)).expect("ddl");

    let (camp, _) = block_on(PromotionService::create_campaign(
        &store,
        &sink,
        &owner,
        CreateCampaignRequest {
            seller_id: None,
            name: "Mkt Shared".into(),
            description: None,
            campaign_identifier: "MKT_E2E".into(),
            restore_budget_on_return: false,
            starts_at_ms: None,
            ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Spend,
                currency_code: Some("INR".into()),
                allow_fx_conversion: false,
                attribute_key: None,
                limit_minor: Some(50_000),
                limit_per_attr_minor: None,
            }),
            metadata: Value::Null,
        },
        now,
    ))
    .expect("camp");

    let mut req = sample_create_promo_req(
        "MKT10",
        PromotionLane::OrderBasket,
        CostBearer::Shared,
        5_000,
        false,
        CalcKind::Fixed,
        (10_000, 0),
    );
    req.campaign_id = Some(camp.id.clone());
    req.is_automatic = true;
    let p_mkt = block_on(PromotionService::create_promotion_full(
        &store,
        &sink,
        &owner,
        req,
        b"pep",
        now + 10,
    ))
    .expect("p");

    let eval_ctx = PromotionEvalContext {
        shop_id: shop.as_str().into(),
        order_or_cart_id: "cart_split_e2e".into(),
        order_group_id: Some("og_e2e".into()),
        document_kind: DocumentKind::Checkout,
        recalculate_shipping_promotions: true,
        sales_channel_id: None,
        country_code: Some("IN".into()),
        province_code: None,
        postal_code: None,
        currency_code: CurrencyCode::INR,
        fx_snapshot: None,
        eval_time_ms: now + 20,
        timezone_offset_secs: 19_800,
        customer_id: None,
        customer_group_ids: vec![],
        company_id: None,
        is_staff: false,
        completed_orders_count: 1,
        days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0,
        customer_identity_hmac: Some("id_e2e".into()),
        rto_risk_score: 0,
        disable_promotions: false,
        locale: None,
        lines: vec![
            PromotionLineInput {
                line_id: "sa".into(),
                product_id: "pa".into(),
                variant_id: "va".into(),
                seller_id: Some("seller_A".into()),
                product_type_id: None,
                category_ids: vec![],
                collection_ids: vec![],
                tag_ids: vec![],
                hsn_code: Some("6109".into()),
                gst_rate_ppm: 120_000,
                is_discountable: true,
                is_giftcard: false,
                is_b2b_negotiated: false,
                has_materialized_catalog_discount: false,
                catalog_stacks_with_cart: true,
                compare_at_unit_minor: None,
                unit_price_minor: 30_000,
                tax_inclusive_unit_minor: None,
                quantity: 2,
                weight_grams: 100,
                volume_cm3: 100,
                free_shipping_ineligible: false,
            },
            PromotionLineInput {
                line_id: "sb".into(),
                product_id: "pb".into(),
                variant_id: "vb".into(),
                seller_id: Some("seller_B".into()),
                product_type_id: None,
                category_ids: vec![],
                collection_ids: vec![],
                tag_ids: vec![],
                hsn_code: Some("8517".into()),
                gst_rate_ppm: 180_000,
                is_discountable: true,
                is_giftcard: false,
                is_b2b_negotiated: false,
                has_materialized_catalog_discount: false,
                catalog_stacks_with_cart: true,
                compare_at_unit_minor: None,
                unit_price_minor: 40_000,
                tax_inclusive_unit_minor: None,
                quantity: 1,
                weight_grams: 100,
                volume_cm3: 100,
                free_shipping_ineligible: false,
            },
        ],
        shipping_methods: Vec::new(),
        payment: None,
        entered_coupon_codes: vec![],
        parked_coupon_codes: vec![],
        visit_path: None,
    };

    let eval = block_on(PromotionService::evaluate_cart_authoritative(
        &store,
        &sf,
        &eval_ctx,
        &HashMap::new(),
        None,
        b"pep",
    ))
    .expect("eval split");
    let bd = eval.applied_promotions.first().expect("bd");
    assert_eq!(bd.seller_attribution.total_discount_minor, 10_000);
    assert_eq!(bd.seller_attribution.seller_cost_minor, 5_000);
    assert_eq!(bd.seller_attribution.platform_cost_minor, 5_000);

    let claimed = block_on(PromotionService::claim_promotions_for_checkout(
        &store,
        &sink,
        &sf,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_split_e2e".into(),
            order_group_id: Some("og_e2e".into()),
            customer_id: None,
            customer_identity_raw: Some("buyer@split.in".into()),
            card_alias_hmac: None,
            currency_code: "INR".into(),
            items: vec![ClaimCheckoutPromoItem {
                promotion_id: p_mkt.promotion.id,
                promotion_code: Some("MKT10".into()),
                claimed_discount_minor: 10_000,
                seller_cost_minor: 5_000,
                platform_cost_minor: 5_000,
                fx_rate_ppm: 1_000_000,
                seller_shares_json: serde_json::to_string(&bd.seller_attribution.seller_shares)
                    .expect("ss"),
                hsn_gst_shares_json: serde_json::to_string(&eval.hsn_gst_discounts).expect("hsn"),
                line_shares_json: serde_json::to_string(&eval.line_deltas).expect("ls"),
                quote_id: None,
            }],
        },
        b"pep",
        now + 30,
    ))
    .expect("claim");
    block_on(PromotionService::commit_claimed_promotions(
        &store,
        &sink,
        &owner,
        "cart_split_e2e",
        "ord_og",
        now + 40,
    ))
    .expect("commit");

    let red_id = claimed.first().expect("c").id.clone();
    let cancel_b = block_on(PromotionService::reverse_or_cancel_redemption(
        &store,
        &sink,
        &owner,
        ReverseRedemptionRequest {
            redemption_id: red_id.clone(),
            reversal_id: "og_cancel_b".into(),
            reversal_kind: ReversalKind::PreDispatchCancel,
            seller_id: Some("seller_B".into()),
            returned_items: vec![ReturnItemQtyInput {
                line_id: "sb".into(),
                seller_id: Some("seller_B".into()),
                quantity: 1,
            }],
        },
        now + 50,
    ))
    .expect("cancel b");
    assert_eq!(cancel_b.reversed_discount_minor, 4_000);
    assert!(cancel_b.budget_restored);

    let ret_a = block_on(PromotionService::reverse_or_cancel_redemption(
        &store,
        &sink,
        &owner,
        ReverseRedemptionRequest {
            redemption_id: red_id,
            reversal_id: "og_ret_a".into(),
            reversal_kind: ReversalKind::PostDeliveryReturn,
            seller_id: Some("seller_A".into()),
            returned_items: vec![ReturnItemQtyInput {
                line_id: "sa".into(),
                seller_id: Some("seller_A".into()),
                quantity: 1,
            }],
        },
        now + 60,
    ))
    .expect("ret a");
    assert_eq!(
        (
            ret_a.reversed_discount_minor,
            ret_a.seller_reversed_minor,
            ret_a.platform_reversed_minor
        ),
        (3_000, 1_500, 1_500)
    );
    assert!(!ret_a.budget_restored);

    let (_, b_after) =
        block_on(PromotionRepository::get_campaign_with_budget(&store, &shop, &camp.id))
            .expect("g")
            .expect("s");
    assert_eq!(b_after.expect("b").used_minor, 6_000);
}
