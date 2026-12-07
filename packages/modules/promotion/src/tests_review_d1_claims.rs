//! TDD Cluster 3 (C2, C3): single-batch atomic claims, attribute budgets, FX, & hold guards.
#![allow(clippy::expect_used)]

use crate::code_batch_ops::CodeBatchOps;
use crate::migrations::apply_migrations;
use crate::models::{
    BudgetType, CalcKind, PromotionLane, RedemptionStatus,
};
use crate::models_eval::RejectionCode;
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput};
use crate::models_requests::{
    ClaimCheckoutPromoItem, ClaimCheckoutRequest, CreateCampaignRequest, CreateCodeBatchRequest,
    UpsertBudgetRequest,
};
use crate::repository::PromotionRepository;
use crate::repository_codes::CodeRepository;
use crate::service::PromotionService;
use crate::test_sqlite::{
    owner_ctx, sample_create_promo_req, storefront_ctx, RecordingEventSink, SqliteTestStore,
};
use futures::executor::block_on;
use std::collections::HashMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    CampaignId, CurrencyCode, CustomerId, PromotionId, RequestContext, ShopId,
};

fn setup() -> (SqliteTestStore, RecordingEventSink, ShopId, RequestContext) {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("migrations");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    (store, RecordingEventSink::default(), shop, owner)
}

fn line(id: &str, price: i64, qty: i64) -> PromotionLineInput {
    PromotionLineInput {
        line_id: id.into(),
        product_id: "prod_1".into(),
        variant_id: "var_1".into(),
        seller_id: None,
        product_type_id: None,
        category_ids: vec![],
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
        tax_inclusive_unit_minor: None,
        quantity: qty,
        weight_grams: 100,
        volume_cm3: 200,
        free_shipping_ineligible: false,
    }
}

fn claim_item(pid: PromotionId, code: Option<&str>, disc: i64, fx_ppm: i64) -> ClaimCheckoutPromoItem {
    ClaimCheckoutPromoItem {
        promotion_id: pid,
        promotion_code: code.map(str::to_string),
        claimed_discount_minor: disc,
        seller_cost_minor: disc,
        platform_cost_minor: 0,
        fx_rate_ppm: fx_ppm,
        seller_shares_json: "[]".into(),
        hsn_gst_shares_json: "[]".into(),
        line_shares_json: "[]".into(),
        quote_id: None,
    }
}

fn create_promo_in_camp(
    store: &dyn SqlStore,
    sink: &RecordingEventSink,
    owner: &RequestContext,
    camp_id: Option<CampaignId>,
    code: Option<&str>,
    is_auto: bool,
    usage_limit: Option<i64>,
) -> crate::models::PromotionAggregate {
    let mut req = sample_create_promo_req(
        code.unwrap_or("TMP"),
        PromotionLane::OrderBasket,
        crate::models::CostBearer::Seller,
        0,
        false,
        CalcKind::Fixed,
        (5_000, 0),
    );
    req.campaign_id = camp_id;
    req.code = code.map(str::to_string);
    req.is_automatic = is_auto;
    req.usage_limit = usage_limit;
    block_on(PromotionService::create_promotion_full(store, sink, owner, req, b"pepper", 1_000))
        .expect("create promo")
}

#[test]
fn multi_item_claim_is_atomic_and_enforces_attribute_budget_with_fx_and_restore() {
    let (store, sink, shop, owner) = setup();
    let (c1, _) = block_on(PromotionService::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "UsageCamp".into(), description: None,
            campaign_identifier: "C_USG".into(), restore_budget_on_return: true,
            starts_at_ms: None, ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Usage, currency_code: None, allow_fx_conversion: false,
                attribute_key: None, limit_minor: Some(10), limit_per_attr_minor: None,
            }),
            metadata: serde_json::json!({}),
        },
        1_000,
    )).expect("c1");
    let (c2, b2) = block_on(PromotionService::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "AttrFxCamp".into(), description: None,
            campaign_identifier: "C_ATTR".into(), restore_budget_on_return: true,
            starts_at_ms: None, ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::SpendByAttribute, currency_code: Some("USD".into()),
                allow_fx_conversion: true, attribute_key: Some("customer_id".into()),
                limit_minor: None, limit_per_attr_minor: Some(1_000),
            }),
            metadata: serde_json::json!({}),
        },
        1_000,
    )).expect("c2");
    let b2 = b2.expect("b2");
    let p1 = create_promo_in_camp(&store, &sink, &owner, Some(c1.id.clone()), Some("AUTO1"), true, None);
    let mut p2_req = sample_create_promo_req(
        "ATTRFX", PromotionLane::OrderBasket, crate::models::CostBearer::Seller,
        0, false, CalcKind::Fixed, (20_000, 0),
    );
    p2_req.campaign_id = Some(c2.id.clone());
    p2_req.is_automatic = true;
    let p2 = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, p2_req, b"pepper", 1_000))
        .expect("p2");

    let cust1 = CustomerId::new();
    // 1. Atomic multi-item rollback: p1 valid, p2 exceeds attr FX limit (100_000 INR * 0.02 = 2_000 USDc > 1_000).
    let fail_res = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_fail".into(), order_group_id: None,
            customer_id: Some(cust1.clone()), customer_identity_raw: None, card_alias_hmac: None,
            currency_code: "INR".into(),
            items: vec![
                claim_item(p1.promotion.id.clone(), None, 5_000, 1_000_000),
                claim_item(p2.promotion.id.clone(), None, 100_000, 20_000),
            ],
        },
        b"pepper", 1_500,
    ));
    assert!(fail_res.is_err(), "over-budget item 2 must abort whole checkout claim");
    assert_eq!(
        block_on(CodeRepository::list_redemptions_for_order_or_cart(&store, &shop, "cart_fail", None))
            .expect("list").len(),
        0,
        "item 1 must be rolled back atomically with item 2"
    );
    let c1_after = block_on(PromotionRepository::get_campaign_with_budget(&store, &shop, &c1.id))
        .expect("c1").expect("some").1.expect("b1");
    assert_eq!(c1_after.used_minor, 0, "campaign 1 budget must stay 0 after rollback");

    // 2. Succeed within FX attribute budget: 40_000 INR * 0.02 = 800 USD cents <= 1_000 USD cents.
    let claimed = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_ok".into(), order_group_id: None,
            customer_id: Some(cust1.clone()), customer_identity_raw: None, card_alias_hmac: None,
            currency_code: "INR".into(),
            items: vec![
                claim_item(p1.promotion.id.clone(), None, 5_000, 1_000_000),
                claim_item(p2.promotion.id.clone(), None, 40_000, 20_000),
            ],
        },
        b"pepper", 1_600,
    )).expect("claim ok");
    assert_eq!(claimed.len(), 2);

    let usages = block_on(PromotionRepository::list_budget_usages_for_key(
        &store, &shop, std::slice::from_ref(&b2.id), cust1.as_str(),
    )).expect("usages");
    assert_eq!(usages.get(&b2.id).map(|u| u.used_minor), Some(800));

    // Release restores attribute budget usage too!
    let rel = block_on(PromotionService::release_or_revoke_promotions(
        &store, &sink, &owner, "cart_ok", 1_700,
    )).expect("release");
    assert_eq!(rel, 2);
    let usages_after = block_on(PromotionRepository::list_budget_usages_for_key(
        &store, &shop, std::slice::from_ref(&b2.id), cust1.as_str(),
    )).expect("usages");
    assert_eq!(usages_after.get(&b2.id).map(|u| u.used_minor), Some(0));

    // Re-claim after RELEASED succeeds cleanly and blocks missing card_alias when attribute_key = card_alias_hmac.
    let re_claimed = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_ok".into(), order_group_id: None,
            customer_id: Some(cust1.clone()), customer_identity_raw: None, card_alias_hmac: None,
            currency_code: "INR".into(),
            items: vec![claim_item(p2.promotion.id.clone(), None, 40_000, 20_000)],
        },
        b"pepper", 1_800,
    )).expect("re-claim after RELEASED");
    assert_eq!(re_claimed.first().expect("rec").status, RedemptionStatus::Claimed);

    // evaluate_cart_authoritative looks up customer_id attribute budget accurately.
    let mut ectx = PromotionEvalContext {
        shop_id: shop.as_str().into(), order_or_cart_id: "eval_c".into(), order_group_id: None,
        document_kind: crate::models::DocumentKind::Cart, recalculate_shipping_promotions: true,
        sales_channel_id: None, country_code: Some("IN".into()), province_code: None, postal_code: None,
        currency_code: CurrencyCode::INR, fx_snapshot: None, eval_time_ms: 2_000,
        timezone_offset_secs: 0, customer_id: Some(cust1), customer_group_ids: vec![],
        company_id: None, is_staff: false, completed_orders_count: 0,
        days_since_last_completed_order: None, lifetime_paid_spend_minor: 0,
        customer_identity_hmac: None, rto_risk_score: 0, disable_promotions: false, locale: None,
        lines: vec![line("l1", 20_000, 1)], shipping_methods: vec![], payment: None,
        entered_coupon_codes: vec![], parked_coupon_codes: vec![], visit_path: None,
    };
    ectx.fx_snapshot = Some(crate::models_inputs::PromoFxSnapshot {
        base_currency: CurrencyCode::USD,
        rates: vec![storeos_currency::CurrencyRateFactorDto {
            currency: CurrencyCode::INR,
            to_factor: rust_decimal::Decimal::new(50, 0),
            from_factor: rust_decimal::Decimal::new(1, 0) / rust_decimal::Decimal::new(50, 0),
        }],
        expires_at_ms: i64::MAX,
    });
    // p2 gives 5_000 INR = $100 USD -> 800 + 10_000 > 1_000 -> rejected!
    let eval_res = block_on(PromotionService::evaluate_cart_authoritative(
        &store, &owner, &ectx, &HashMap::new(), None, b"pepper",
    )).expect("eval");
    assert!(!eval_res.applied_promotions.iter().any(|a| a.promotion_id == p2.promotion.id));
    assert!(eval_res.diagnostics.iter().any(|d| d.rejection_code == RejectionCode::BudgetOrUsageExhausted));
}

#[test]
fn batch_code_ownership_hold_guard_and_released_retry_claim() {
    let (store, sink, shop, owner) = setup();
    let master = storeos_kernel::types::SecretString::new("0123456789abcdef0123456789abcdef");
    let pa = create_promo_in_camp(&store, &sink, &owner, None, None, false, None);
    let pb = create_promo_in_camp(&store, &sink, &owner, None, None, false, None);

    let ba = block_on(PromotionService::generate_code_batch(
        &store, &sink, &owner,
        CreateCodeBatchRequest {
            promotion_id: pa.promotion.id.clone(), pattern: "AA%s%s%d%d".into(),
            requested_count: 1, per_code_usage_limit: 1, hold_ttl_ms: 60_000,
        },
        b"pepper", &master, 1_000,
    )).expect("ba");
    let bb = block_on(PromotionService::generate_code_batch(
        &store, &sink, &owner,
        CreateCodeBatchRequest {
            promotion_id: pb.promotion.id.clone(), pattern: "BB%s%s%d%d".into(),
            requested_count: 1, per_code_usage_limit: 1, hold_ttl_ms: 60_000,
        },
        b"pepper", &master, 1_000,
    )).expect("bb");
    let code_a = block_on(PromotionService::export_batch_codes_unsealed(&store, &owner, &ba.id, &master, 10, 0))
        .expect("exp a").first().expect("a0").1.clone();
    let code_b = block_on(PromotionService::export_batch_codes_unsealed(&store, &owner, &bb.id, &master, 10, 0))
        .expect("exp b").first().expect("b0").1.clone();

    // 1. Batch-only manual promo requires a code!
    let no_code = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "c_nocode".into(), order_group_id: None, customer_id: None,
            customer_identity_raw: None, card_alias_hmac: None, currency_code: "INR".into(),
            items: vec![claim_item(pa.promotion.id.clone(), None, 5_000, 1_000_000)],
        },
        b"pepper", 1_100,
    ));
    assert!(no_code.is_err(), "manual batch promo without code must fail");

    // 2. Code belonging to pb cannot claim pa!
    let cross = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "c_cross".into(), order_group_id: None, customer_id: None,
            customer_identity_raw: None, card_alias_hmac: None, currency_code: "INR".into(),
            items: vec![claim_item(pa.promotion.id.clone(), Some(&code_b), 5_000, 1_000_000)],
        },
        b"pepper", 1_100,
    ));
    assert!(cross.is_err(), "code from promo B must be rejected for promo A");

    // 3. Hold code_a on cart_holder -> cart_thief cannot steal while unexpired!
    let sf = storefront_ctx(shop.clone(), None);
    block_on(CodeBatchOps::hold_batch_code_for_cart(
        &store, &sink, &sf, &pa.promotion.id, &code_a, "cart_holder", 60_000, b"pepper", 1_200,
    )).expect("hold");
    let thief = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_thief".into(), order_group_id: None, customer_id: None,
            customer_identity_raw: None, card_alias_hmac: None, currency_code: "INR".into(),
            items: vec![claim_item(pa.promotion.id.clone(), Some(&code_a), 5_000, 1_000_000)],
        },
        b"pepper", 1_250,
    ));
    assert!(thief.is_err(), "cart_thief must not claim code held by cart_holder");

    // 4. cart_holder claims -> releases -> re-claims same cart cleanly.
    block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_holder".into(), order_group_id: None, customer_id: None,
            customer_identity_raw: None, card_alias_hmac: None, currency_code: "INR".into(),
            items: vec![claim_item(pa.promotion.id.clone(), Some(&code_a), 5_000, 1_000_000)],
        },
        b"pepper", 1_300,
    )).expect("holder claim");
    block_on(PromotionService::release_or_revoke_promotions(&store, &sink, &owner, "cart_holder", 1_350))
        .expect("release");
    let retry = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_holder".into(), order_group_id: None, customer_id: None,
            customer_identity_raw: None, card_alias_hmac: None, currency_code: "INR".into(),
            items: vec![claim_item(pa.promotion.id.clone(), Some(&code_a), 5_000, 1_000_000)],
        },
        b"pepper", 1_400,
    )).expect("retry after RELEASED");
    assert_eq!(retry.first().expect("r0").status, RedemptionStatus::Claimed);
}
