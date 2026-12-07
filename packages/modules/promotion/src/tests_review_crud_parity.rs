//! TDD Cluster 3 (I1, I2, Minor #1) & Promotion CRUD parity tests.
#![allow(clippy::expect_used)]

use crate::crud_management_ops::{ListCampaignsFilter, ListPromotionsFilter, UpdatePromotionRuleInput};
use crate::migrations::apply_migrations;
use crate::models::{
    CalcKind, PaymentQuoteStatus, PromoCodeStatus, PromoStatus, PromotionLane, ReversalKind,
    RuleMatchPolicy, RuleScope,
};
use crate::models_eval::LineDiscountDelta;
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput, ReturnItemQtyInput};
use crate::models_requests::{
    ClaimCheckoutPromoItem, ClaimCheckoutRequest, CreateCampaignRequest, CreateCodeBatchRequest,
    CreatePaymentOfferQuoteRequest, CreateRuleInput, ReverseRedemptionRequest,
    UpsertStrategyRuleRequest,
};
use crate::repository::PromotionRepository;
use crate::repository_quotes::QuoteRepository;
use crate::service::PromotionService;
use crate::test_sqlite::{
    owner_ctx, sample_create_promo_req, RaceSqlStore, RecordingEventSink, SqliteTestStore,
};
use futures::executor::block_on;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::extensions::{
    CartSnapshot, StrategyAction, StrategyMatchMode, StrategyRuleKind,
};
use storeos_kernel::types::{
    CartId, CurrencyCode, CustomerId, EngineError, Paise, PromotionId, RequestContext, ShopId,
};

fn setup() -> (SqliteTestStore, RecordingEventSink, ShopId, RequestContext) {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("migrations");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    (store, RecordingEventSink::default(), shop, owner)
}

fn claim_item(pid: PromotionId, code: Option<&str>, disc: i64) -> ClaimCheckoutPromoItem {
    ClaimCheckoutPromoItem {
        promotion_id: pid,
        promotion_code: code.map(str::to_string),
        claimed_discount_minor: disc,
        seller_cost_minor: disc,
        platform_cost_minor: 0,
        fx_rate_ppm: 1_000_000,
        seller_shares_json: "[]".into(),
        hsn_gst_shares_json: "[]".into(),
        line_shares_json: "[]".into(),
        quote_id: None,
    }
}

#[test]
fn payment_offer_quote_validation_binding_void_and_atomic_velocity() {
    let (store, sink, shop, owner) = setup();
    let pay_promo = {
        let req = sample_create_promo_req(
            "HDFC10", PromotionLane::PaymentOffer, crate::models::CostBearer::Platform,
            10_000, false, CalcKind::Fixed, (5_000, 0),
        );
        block_on(PromotionService::create_promotion_full(&store, &sink, &owner, req, b"pepper", 1_000))
            .expect("pay promo")
    };
    let std_req = sample_create_promo_req(
        "STD1", PromotionLane::OrderBasket, crate::models::CostBearer::Seller,
        0, false, CalcKind::Fixed, (5_000, 0),
    );
    let std_promo = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, std_req, b"pepper", 1_000))
        .expect("std promo");

    for (pid, base, disc, curr) in [
        (pay_promo.promotion.id.clone(), 0, 5_000, "INR"),
        (pay_promo.promotion.id.clone(), 4_000, 5_000, "INR"),
        (pay_promo.promotion.id.clone(), 10_000, 0, "INR"),
        (pay_promo.promotion.id.clone(), 10_000, 5_000, "USD"),
        (std_promo.promotion.id.clone(), 10_000, 5_000, "INR"),
    ] {
        let r = block_on(PromotionService::create_payment_offer_quote(
            &store, &sink, &owner,
            CreatePaymentOfferQuoteRequest {
                promotion_id: pid, order_or_cart_id: "c_q".into(),
                instrument_fingerprint_raw: "bin:411111".into(), eligible_base_minor: base,
                offer_discount_minor: disc, cashback_minor: 0, currency_code: curr.into(),
                ttl_ms: 60_000,
            },
            b"pepper", 1_100,
        ));
        assert!(r.is_err(), "invalid quote ({base}, {disc}, {curr}) must fail");
    }

    let q_void = block_on(PromotionService::create_payment_offer_quote(
        &store, &sink, &owner,
        CreatePaymentOfferQuoteRequest {
            promotion_id: pay_promo.promotion.id.clone(), order_or_cart_id: "c_void".into(),
            instrument_fingerprint_raw: "bin:411111".into(), eligible_base_minor: 20_000,
            offer_discount_minor: 5_000, cashback_minor: 0, currency_code: "INR".into(),
            ttl_ms: 60_000,
        },
        b"pepper", 1_200,
    )).expect("q_void");
    let _ = block_on(PromotionService::verify_and_lock_payment_offer(
        &store, &sink, &owner, &q_void.id, "bin:999999", None, b"pepper", 1_250,
    ));
    let void_outbox = block_on(store.query_one_opt(
        "SELECT COUNT(*) AS cnt FROM outbox_events WHERE shop_id = ? AND event_name = 'promotion.payment_quote.voided'",
        vec![(&shop).into()],
    )).expect("q").and_then(|m| m.get("cnt").and_then(|v| v.as_i64())).unwrap_or(0);
    assert_eq!(void_outbox, 1, "voided quote must emit outbox event");

    let q2 = block_on(PromotionService::create_payment_offer_quote(
        &store, &sink, &owner,
        CreatePaymentOfferQuoteRequest {
            promotion_id: pay_promo.promotion.id.clone(), order_or_cart_id: "c_bind".into(),
            instrument_fingerprint_raw: "bin:411111".into(), eligible_base_minor: 20_000,
            offer_discount_minor: 5_000, cashback_minor: 0, currency_code: "INR".into(),
            ttl_ms: 60_000,
        },
        b"pepper", 1_300,
    )).expect("q2");
    let q3 = block_on(PromotionService::create_payment_offer_quote(
        &store, &sink, &owner,
        CreatePaymentOfferQuoteRequest {
            promotion_id: pay_promo.promotion.id.clone(), order_or_cart_id: "c_bind".into(),
            instrument_fingerprint_raw: "bin:411111".into(), eligible_base_minor: 20_000,
            offer_discount_minor: 2_000, cashback_minor: 0, currency_code: "INR".into(),
            ttl_ms: 60_000,
        },
        b"pepper", 1_301,
    )).expect("q3");
    let mut item_q2 = claim_item(pay_promo.promotion.id.clone(), None, 5_000);
    item_q2.quote_id = Some(q2.id.clone());
    block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "c_bind".into(), order_group_id: None, customer_id: None,
            customer_identity_raw: None, card_alias_hmac: None, currency_code: "INR".into(),
            items: vec![item_q2],
        },
        b"pepper", 1_350,
    )).expect("claim bound q2");
    block_on(PromotionService::commit_claimed_promotions(&store, &sink, &owner, "c_bind", "ord_bind", 1_400))
        .expect("commit");
    assert_eq!(block_on(QuoteRepository::find_quote_by_id(&store, &shop, &q2.id)).expect("q2").expect("s").status, PaymentQuoteStatus::Consumed);
    assert_eq!(block_on(QuoteRepository::find_quote_by_id(&store, &shop, &q3.id)).expect("q3").expect("s").status, PaymentQuoteStatus::Quoted);

    let race_inner = SqliteTestStore::new();
    block_on(apply_migrations(&race_inner, 1_000)).expect("mig");
    let p_lim = {
        let mut req = sample_create_promo_req(
            "ONCEONLY", PromotionLane::OrderBasket, crate::models::CostBearer::Seller,
            0, false, CalcKind::Fixed, (1_000, 0),
        );
        req.is_automatic = true;
        req.per_customer_limit = Some(1);
        block_on(PromotionService::create_promotion_full(&race_inner, &sink, &owner, req, b"pepper", 1_000))
            .expect("p_lim")
    };
    let cust_race = CustomerId::new();
    let rid_other = storeos_kernel::types::PromotionRedemptionId::new();
    let race = RaceSqlStore { inner: race_inner, pre_batch_sql: std::cell::RefCell::new(None), armed: std::cell::Cell::new(false) };
    race.arm_once(SqlStmt::new(
        "INSERT INTO promotion_redemptions (id, shop_id, promotion_id, order_or_cart_id, deduction_key, customer_id, currency_code, fx_rate_ppm, status, claimed_discount_minor, created_at_ms, updated_at_ms) VALUES (?, ?, ?, 'c_r1', 'c_r1:p', ?, 'INR', 1000000, 'CLAIMED', 1000, 1500, 1500)",
        vec![(&rid_other).into(), (&shop).into(), (&p_lim.promotion.id).into(), cust_race.as_str().into()],
    ));
    let raced = block_on(PromotionService::claim_promotions_for_checkout(
        &race, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "c_r2".into(), order_group_id: None,
            customer_id: Some(cust_race), customer_identity_raw: None, card_alias_hmac: None,
            currency_code: "INR".into(), items: vec![claim_item(p_lim.promotion.id, None, 1_000)],
        },
        b"pepper", 1_600,
    ));
    assert!(matches!(raced, Err(EngineError::Conflict { .. })));
}

#[test]
fn reversal_restores_used_count_and_enforces_per_line_remaining_cap() {
    let (store, sink, shop, owner) = setup();
    let master = storeos_kernel::types::SecretString::new("0123456789abcdef0123456789abcdef");
    let mut preq = sample_create_promo_req(
        "TMP", PromotionLane::OrderBasket, crate::models::CostBearer::Seller,
        0, false, CalcKind::Fixed, (3_000, 0),
    );
    preq.code = None;
    preq.usage_limit = Some(2);
    let promo = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, preq, b"pepper", 1_000))
        .expect("promo");
    let batch = block_on(PromotionService::generate_code_batch(
        &store, &sink, &owner,
        CreateCodeBatchRequest {
            promotion_id: promo.promotion.id.clone(), pattern: "REV%s%s%d%d".into(),
            requested_count: 1, per_code_usage_limit: 1, hold_ttl_ms: 60_000,
        },
        b"pepper", &master, 1_000,
    )).expect("batch");
    let code = block_on(PromotionService::export_batch_codes_unsealed(&store, &owner, &batch.id, &master, 10, 0))
        .expect("exp").first().expect("c0").1.clone();

    let lines_json = serde_json::to_string(&vec![
        LineDiscountDelta {
            line_id: "la".into(), seller_id: None, promotion_id: promo.promotion.id.clone(),
            payable_discount_minor: 1_000, ex_tax_discount_minor: 1_000, discounted_qty: 1, free_shipping_granted: false,
        },
        LineDiscountDelta {
            line_id: "lb".into(), seller_id: None, promotion_id: promo.promotion.id.clone(),
            payable_discount_minor: 2_000, ex_tax_discount_minor: 2_000, discounted_qty: 1, free_shipping_granted: false,
        },
    ]).expect("lines");
    let mut item = claim_item(promo.promotion.id.clone(), Some(&code), 3_000);
    item.line_shares_json = lines_json;
    let reds = block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &owner,
        ClaimCheckoutRequest {
            order_or_cart_id: "c_rev".into(), order_group_id: None, customer_id: None,
            customer_identity_raw: None, card_alias_hmac: None, currency_code: "INR".into(),
            items: vec![item],
        },
        b"pepper", 1_100,
    )).expect("claim");
    let rid0 = reds.first().expect("r0").id.clone();
    block_on(PromotionService::commit_claimed_promotions(&store, &sink, &owner, "c_rev", "ord_rev", 1_200))
        .expect("commit");

    let rev1 = block_on(PromotionService::reverse_or_cancel_redemption(
        &store, &sink, &owner,
        ReverseRedemptionRequest {
            redemption_id: rid0.clone(), reversal_id: "rk_la_1".into(),
            reversal_kind: ReversalKind::PostDeliveryReturn, seller_id: None,
            returned_items: vec![ReturnItemQtyInput { line_id: "la".into(), seller_id: None, quantity: 1 }],
        },
        1_300,
    )).expect("rev1");
    assert_eq!(rev1.reversed_discount_minor, 1_000);
    let rev_dup = block_on(PromotionService::reverse_or_cancel_redemption(
        &store, &sink, &owner,
        ReverseRedemptionRequest {
            redemption_id: rid0.clone(), reversal_id: "rk_la_2".into(),
            reversal_kind: ReversalKind::PostDeliveryReturn, seller_id: None,
            returned_items: vec![ReturnItemQtyInput { line_id: "la".into(), seller_id: None, quantity: 1 }],
        },
        1_350,
    )).expect("rev_dup");
    assert_eq!(rev_dup.reversed_discount_minor, 0, "double return of line A must not steal line B");

    let rev_cancel = block_on(PromotionService::reverse_or_cancel_redemption(
        &store, &sink, &owner,
        ReverseRedemptionRequest {
            redemption_id: rid0, reversal_id: "rk_lb_cancel".into(),
            reversal_kind: ReversalKind::PreDispatchCancel, seller_id: None,
            returned_items: vec![ReturnItemQtyInput { line_id: "lb".into(), seller_id: None, quantity: 1 }],
        },
        1_400,
    )).expect("rev_cancel");
    assert_eq!(rev_cancel.reversed_discount_minor, 2_000);
    let p_after = block_on(PromotionRepository::get_promotion_aggregate(&store, &shop, &promo.promotion.id))
        .expect("get").expect("some");
    assert_eq!(p_after.promotion.used_count, 0, "PreDispatchCancel must restore used_count");
    let codes = block_on(PromotionService::export_batch_codes_unsealed(&store, &owner, &batch.id, &master, 10, 0))
        .expect("exp");
    let c0 = &codes.first().expect("c0").0;
    assert_eq!(c0.status, PromoCodeStatus::Unused);
    assert_eq!(c0.used_count, 0);
}

#[test]
fn crud_parity_and_service_forwarders_work() {
    let (store, sink, shop, owner) = setup();
    let master = storeos_kernel::types::SecretString::new("0123456789abcdef0123456789abcdef");
    let (c1, _) = block_on(PromotionService::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "DiwaliMega".into(), description: None,
            campaign_identifier: "DIWALI26".into(), restore_budget_on_return: false,
            starts_at_ms: None, ends_at_ms: None, budget: None, metadata: serde_json::json!({}),
        },
        1_000,
    )).expect("c1");
    let (c2, _) = block_on(PromotionService::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: Some("sel_1".into()), name: "Holi".into(), description: None,
            campaign_identifier: "HOLI26".into(), restore_budget_on_return: false,
            starts_at_ms: None, ends_at_ms: None, budget: None, metadata: serde_json::json!({}),
        },
        1_001,
    )).expect("c2");

    assert!(block_on(PromotionService::retrieve_campaign(&store, &owner, &c1.id)).expect("ret").is_some());
    let (camps, total_c) = block_on(PromotionService::list_and_count_campaigns(
        &store, &owner, ListCampaignsFilter { q: Some("Diwali".into()), seller_id: None, limit: 10, offset: 0 },
    )).expect("list_and_count");
    assert_eq!((camps.len(), total_c), (1, 1));
    assert_eq!(block_on(PromotionService::list_campaigns(&store, &owner, ListCampaignsFilter { limit: 10, ..Default::default() })).expect("lc").len(), 2);

    let mut req_p1 = sample_create_promo_req("CAT10", PromotionLane::LineCatalog, crate::models::CostBearer::Seller, 0, false, CalcKind::Fixed, (1_000, 0));
    req_p1.is_automatic = true;
    let p1 = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, req_p1, b"pepper", 1_000)).expect("p1");
    let mut req_p2 = sample_create_promo_req("TMP2", PromotionLane::OrderBasket, crate::models::CostBearer::Seller, 0, false, CalcKind::Fixed, (2_000, 0));
    req_p2.code = None;
    let p2 = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, req_p2, b"pepper", 1_000)).expect("p2");

    assert_eq!(block_on(PromotionService::add_promotions_to_campaign(&store, &sink, &owner, &c1.id, &[p1.promotion.id.clone(), p2.promotion.id.clone()], 1_100)).expect("add_to_c"), 2);
    let (plist, pcount) = block_on(PromotionService::list_and_count_promotions(
        &store, &owner, ListPromotionsFilter { campaign_id: Some(c1.id.clone()), status: Some(PromoStatus::Active), limit: 10, offset: 0, ..Default::default() },
    )).expect("lcp");
    assert_eq!((plist.len(), pcount), (2, 2));
    assert_eq!(block_on(PromotionService::remove_promotions_from_campaign(&store, &sink, &owner, &c1.id, std::slice::from_ref(&p2.promotion.id), 1_150)).expect("rem_from_c"), 1);
    assert_eq!(block_on(PromotionService::list_promotions(&store, &owner, ListPromotionsFilter { campaign_id: Some(c1.id), limit: 10, ..Default::default() })).expect("lp").len(), 1);

    // Rules add / list / update / remove.
    let added = block_on(PromotionService::add_promotion_rules(
        &store, &sink, &owner, &p1.promotion.id,
        vec![CreateRuleInput {
            scope: RuleScope::Rule, match_policy: RuleMatchPolicy::All,
            attribute: "country_code".into(), operator: "EQ".into(), values: vec!["IN".into()], description: None,
        }],
        1_200,
    )).expect("add rules");
    assert_eq!(added.len(), 1);
    let rule_id0 = added.first().expect("r0").id.clone();
    let updated = block_on(PromotionService::update_promotion_rules(
        &store, &sink, &owner, &p1.promotion.id,
        vec![UpdatePromotionRuleInput {
            id: rule_id0.clone(), scope: None, match_policy: None, attribute: None,
            operator: Some("IN".into()), values: Some(vec!["IN".into(), "SG".into()]), description: Some("Asia".into()),
        }],
        1_250,
    )).expect("upd rules");
    assert_eq!(updated.first().expect("u0").values, vec!["IN", "SG"]);
    assert_eq!(block_on(PromotionService::list_promotion_rules(&store, &owner, &p1.promotion.id, Some(RuleScope::Rule))).expect("list rules").len(), 1);
    assert_eq!(block_on(PromotionService::remove_promotion_rules(&store, &sink, &owner, &p1.promotion.id, &[rule_id0], 1_300)).expect("rem rules"), 1);
    assert_eq!(block_on(PromotionService::list_promotion_rules(&store, &owner, &p1.promotion.id, None)).expect("list rules").len(), 0);

    // Service forwarders (Minor #1): hold_batch_code_for_cart, sync_materialized_discounts, evaluate_post_promo_strategy_rules, soft_delete_promotion, soft_delete_campaign.
    let batch = block_on(PromotionService::generate_code_batch(
        &store, &sink, &owner,
        CreateCodeBatchRequest { promotion_id: p2.promotion.id.clone(), pattern: "SVC%s%s%d%d".into(), requested_count: 1, per_code_usage_limit: 1, hold_ttl_ms: 60_000 },
        b"pepper", &master, 1_310,
    )).expect("batch");
    let raw_c = block_on(PromotionService::export_batch_codes_unsealed(&store, &owner, &batch.id, &master, 10, 0)).expect("exp").first().expect("rc0").1.clone();
    assert!(block_on(PromotionService::hold_batch_code_for_cart(&store, &sink, &owner, &p2.promotion.id, &raw_c, "c_svc", 60_000, b"pepper", 1_320)).is_ok());
    assert_eq!(block_on(PromotionService::sync_materialized_discounts(&store, &sink, &owner, "web", "INR", &[("var_1".into(), 10_000)], &p1, 1_330)).expect("mat"), 1);

    let sr = block_on(PromotionService::upsert_strategy_rule_occ(
        &store, &sink, &owner,
        UpsertStrategyRuleRequest {
            id: None, expected_version: None, name: "NoCod".into(),
            rule_kind: StrategyRuleKind::PaymentCustomization, match_mode: StrategyMatchMode::All,
            conditions: vec![], extended_ast: None, action: StrategyAction::SuppressCod, priority: 1, is_active: true,
        },
        1_340,
    )).expect("sr");
    let ectx = PromotionEvalContext {
        shop_id: shop.as_str().into(), order_or_cart_id: "c_s".into(), order_group_id: None,
        document_kind: crate::models::DocumentKind::Cart, recalculate_shipping_promotions: true,
        sales_channel_id: Some("web".into()), country_code: Some("IN".into()), province_code: None,
        postal_code: None, currency_code: CurrencyCode::INR, fx_snapshot: None, eval_time_ms: 1_350,
        timezone_offset_secs: 0, customer_id: None, customer_group_ids: vec![], company_id: None,
        is_staff: false, completed_orders_count: 0, days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0, customer_identity_hmac: None, rto_risk_score: 0,
        disable_promotions: false, locale: None, lines: vec![PromotionLineInput {
            line_id: "l1".into(), product_id: "p".into(), variant_id: "var_1".into(), seller_id: None,
            product_type_id: None, category_ids: vec![], collection_ids: vec![], tag_ids: vec![],
            hsn_code: None, gst_rate_ppm: 0, is_discountable: true, is_giftcard: false,
            is_b2b_negotiated: false, has_materialized_catalog_discount: false,
            catalog_stacks_with_cart: true, compare_at_unit_minor: None, unit_price_minor: 10_000,
            tax_inclusive_unit_minor: None, quantity: 1, weight_grams: 10, volume_cm3: 10,
            free_shipping_ineligible: false,
        }], shipping_methods: vec![], payment: None, entered_coupon_codes: vec![],
        parked_coupon_codes: vec![], visit_path: None,
    };
    let snap = CartSnapshot { cart_id: CartId::new(), subtotal: Paise(10_000), pincode: Some("400001".into()), lines: vec![] };
    let mut pay_opts = vec![storeos_kernel::extensions::PaymentOptionView { id: "cod".into(), label: "Cash on Delivery".into(), is_cod: true, advance_cod_min_pct: None, fee: Paise(0) }];
    let mut rates = vec![];
    let _ = PromotionService::evaluate_post_promo_strategy_rules(&owner, &ectx, 9_000, &snap, &[], &[sr], &mut pay_opts, &mut rates);
    assert!(!pay_opts.iter().any(|p| p.is_cod));

    assert!(block_on(PromotionService::soft_delete_promotion(&store, &sink, &owner, &p1.promotion.id, p1.promotion.version, 1_400)).is_err());
    let latest_p1 = block_on(PromotionService::retrieve_promotion(&store, &owner, &p1.promotion.id)).expect("ret").expect("some");
    block_on(PromotionService::soft_delete_promotion(&store, &sink, &owner, &p1.promotion.id, latest_p1.promotion.version, 1_400)).expect("del p1");
    assert!(block_on(PromotionService::retrieve_promotion(&store, &owner, &p1.promotion.id)).expect("get").is_none());
    block_on(PromotionService::soft_delete_campaign(&store, &sink, &owner, &c2.id, c2.version, 1_410)).expect("del c2");
    assert!(block_on(PromotionService::retrieve_campaign(&store, &owner, &c2.id)).expect("get").is_none());
}
