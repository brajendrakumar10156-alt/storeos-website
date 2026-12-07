//! TDD Cluster 1 tests (C4, I5, I6): RBAC secret redaction, fail-closed rule attributes,
//! storefront clamping/anti-oracle, negative/date validation, budget soft-delete,
//! batch `'PENDING'` safety, and strategy rule RBAC/`created_at_ms` preservation.
#![allow(clippy::expect_used)]

use crate::code_batch_ops::CodeBatchOps;
use crate::crud_campaigns::CampaignCrudOps;
use crate::engine_rules::{evaluate_promotion_eligibility, EvalWorkingLine};
use crate::migrations::apply_migrations;
use crate::models::{
    BudgetType, CalcKind, CostBearer, DocumentKind, PromoBitmask, PromotionLane,
    PromotionRuleRecord, RuleMatchPolicy, RuleScope,
};
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput};
use crate::models_requests::{
    CreateCampaignRequest, CreateCodeBatchRequest, CreateRuleInput, CreateTierSlabInput,
    UpsertBudgetRequest, UpsertStrategyRuleRequest,
};
use crate::service::PromotionService;
use crate::test_sqlite::{
    owner_ctx, sample_create_promo_req, sample_promo_agg, storefront_ctx, RecordingEventSink,
    SqliteTestStore,
};
use futures::executor::block_on;
use serde_json::{json, Value};
use std::collections::HashMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::extensions::{
    StrategyAction, StrategyCondition, StrategyMatchMode, StrategyRuleKind,
};
use storeos_kernel::rbac::{strip_restricted_fields, FieldFilterPolicy};
use storeos_kernel::types::{
    Actor, ApiKeyId, CartId, CurrencyCode, CustomerId, EngineError, PromotionRuleId,
    RequestContext, RoleId, SecretString, ShopId, SubscriptionState, UserId,
};

fn setup_store() -> SqliteTestStore {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("migrations");
    store
}

fn line(qty: i64, price: i64) -> PromotionLineInput {
    PromotionLineInput {
        line_id: "l1".into(),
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
        weight_grams: 200,
        volume_cm3: 500,
        free_shipping_ineligible: false,
    }
}

fn eval_ctx(shop: &ShopId, customer_id: Option<CustomerId>) -> PromotionEvalContext {
    PromotionEvalContext {
        shop_id: shop.as_str().into(),
        order_or_cart_id: CartId::new().as_str().into(),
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
        customer_id,
        customer_group_ids: vec![],
        company_id: None,
        is_staff: false,
        completed_orders_count: 0,
        days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0,
        customer_identity_hmac: None,
        rto_risk_score: 0,
        disable_promotions: false,
        locale: Some("en-IN".into()),
        lines: vec![line(1, 50_000)],
        shipping_methods: vec![],
        payment: None,
        entered_coupon_codes: vec![],
        parked_coupon_codes: vec![],
        visit_path: None,
    }
}

#[test]
fn kernel_secret_fields_redact_promo_secrets_for_staff_and_apikey() {
    let shop = ShopId::new();
    let staff = RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["order:read".into()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("staff");
    let api_key = RequestContext::try_new(
        shop.clone(),
        Actor::SecretApiKey {
            key_id: ApiKeyId::new(),
            shop_id: shop,
            permissions: vec!["order:read".into()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("api_key");

    let keys = [
        "card_alias_hmac",
        "code_hmac",
        "code_sealed",
        "customer_identity_hmac",
        "instrument_fingerprint_hmac",
        "quote_hmac",
    ];
    for actor in [&staff.actor, &api_key.actor] {
        let mut v = json!({
            "code": "SAVE20", "discount_minor": 5000,
            "card_alias_hmac": "a", "code_hmac": "b", "code_sealed": "c",
            "customer_identity_hmac": "d", "instrument_fingerprint_hmac": "e", "quote_hmac": "f",
        });
        strip_restricted_fields(actor, &FieldFilterPolicy::default(), &[], &mut v);
        assert_eq!(v.get("code").and_then(Value::as_str), Some("SAVE20"));
        for k in keys {
            assert!(v.get(k).is_none(), "expected {k} stripped for {actor:?}");
        }
    }
}

#[test]
fn unknown_flat_rule_attribute_fails_closed_and_rejected_on_create() {
    let store = setup_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());

    let mut agg = sample_promo_agg(
        &shop, "FC1", None, CostBearer::Seller, 0, CalcKind::Percentage, (0, 1_000),
    );
    agg.promotion.customer_ids.clear();
    agg.rules.push(PromotionRuleRecord {
        id: PromotionRuleId::new(),
        promotion_id: agg.promotion.id.clone(),
        scope: RuleScope::Rule,
        match_policy: RuleMatchPolicy::All,
        attribute: "bogus_typo_attr".into(),
        operator: "IN".into(),
        values: vec!["x".into()],
        description: None,
    });
    let ctx = eval_ctx(&shop, None);
    let wl = vec![EvalWorkingLine {
        input: ctx.lines.first().expect("line 0"),
        base_line_total_minor: 50_000,
        running_total_minor: 50_000,
        tax_inclusive_total_minor: 50_000,
        remaining_buy_qty: 1,
        remaining_target_qty: 1,
    }];
    let out = evaluate_promotion_eligibility(&ctx, &agg, 50_000, &wl);
    assert!(!out.matched, "unknown flat rule attr must fail closed");

    let mut bad = sample_create_promo_req(
        "BADRULE", PromotionLane::OrderBasket, CostBearer::Seller, 0, true, CalcKind::Fixed, (5_000, 0),
    );
    bad.rules.push(CreateRuleInput {
        scope: RuleScope::Rule,
        match_policy: RuleMatchPolicy::All,
        attribute: "bogus_typo_attr".into(),
        operator: "IN".into(),
        values: vec!["x".into()],
        description: None,
    });
    let err = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, bad, b"pep", 1_100));
    assert!(matches!(err, Err(EngineError::Validation { .. })), "expected Validation, got {err:?}");
}

#[test]
fn storefront_eval_clamps_staff_customer_and_hides_manual_hints() {
    let store = setup_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let real_cust = CustomerId::new();
    let spoof_cust = CustomerId::new();

    let mut r_staff = sample_create_promo_req(
        "STAFF50", PromotionLane::OrderBasket, CostBearer::Seller, 0, false, CalcKind::Percentage, (0, 5_000),
    );
    r_staff.is_automatic = true;
    r_staff.only_for_staff = true;
    block_on(PromotionService::create_promotion_full(&store, &sink, &owner, r_staff, b"pep", 1_100)).expect("s");

    let mut r_vip = sample_create_promo_req(
        "VIPONLY", PromotionLane::OrderBasket, CostBearer::Seller, 0, false, CalcKind::Fixed, (2_000, 0),
    );
    r_vip.is_automatic = true;
    r_vip.customer_ids = vec![spoof_cust.clone()];
    block_on(PromotionService::create_promotion_full(&store, &sink, &owner, r_vip, b"pep", 1_200)).expect("v");

    let mut r_man = sample_create_promo_req(
        "SECRET99", PromotionLane::OrderBasket, CostBearer::Seller, 0, false, CalcKind::Fixed, (9_900, 0),
    );
    r_man.is_automatic = false;
    r_man.bitmask = PromoBitmask::FIRST_ORDER;
    r_man.per_customer_limit = Some(1);
    block_on(PromotionService::create_promotion_full(&store, &sink, &owner, r_man, b"pep", 1_300)).expect("m");

    let mut r_auto = sample_create_promo_req(
        "WELC10", PromotionLane::OrderBasket, CostBearer::Seller, 0, false, CalcKind::Fixed, (1_000, 0),
    );
    r_auto.is_automatic = true;
    r_auto.bitmask = PromoBitmask::FIRST_ORDER;
    r_auto.per_customer_limit = Some(1);
    block_on(PromotionService::create_promotion_full(&store, &sink, &owner, r_auto, b"pep", 1_400)).expect("a");

    let mut spoof = eval_ctx(&shop, Some(spoof_cust));
    spoof.is_staff = true;
    let sf_real = storefront_ctx(shop.clone(), Some(real_cust));
    let res = block_on(PromotionService::evaluate_cart_authoritative(
        &store, &sf_real, &spoof, &HashMap::new(), None, b"pep",
    ))
    .expect("eval");
    assert!(
        !res.applied_promotions
            .iter()
            .any(|a| matches!(a.code.as_deref(), Some("STAFF50" | "VIPONLY" | "SECRET99"))),
        "spoofed staff/customer promos must not match"
    );
    assert!(!res.preview_hints.iter().any(|h| h.code.as_deref() == Some("SECRET99")));

    let mut spoof_non_first = spoof.clone();
    spoof_non_first.completed_orders_count = 1;
    let res2 = block_on(PromotionService::evaluate_cart_authoritative(&store, &sf_real, &spoof_non_first, &HashMap::new(), None, b"pep")).expect("eval2");
    assert!(res2.applied_promotions.is_empty());

    let sf_guest = storefront_ctx(shop, None);
    spoof.entered_coupon_codes = vec!["SECRET99".into()];
    let res_g = block_on(PromotionService::evaluate_cart_authoritative(&store, &sf_guest, &spoof, &HashMap::new(), None, b"pep")).expect("guest eval");
    assert!(res_g.applied_promotions.is_empty());
    assert!(!res_g.preview_hints.iter().any(|h| h.code.as_deref() == Some("SECRET99")));
    assert!(res_g.preview_hints.iter().any(|h| h.code.as_deref() == Some("WELC10")));
}

#[test]
fn storefront_hold_batch_code_returns_uniform_not_applicable() {
    let store = setup_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop, None);
    let master = SecretString::new("0123456789abcdef0123456789abcdef");

    let mut req = sample_create_promo_req("UNI", PromotionLane::OrderBasket, CostBearer::Seller, 0, false, CalcKind::Fixed, (2_500, 0));
    req.code = None;
    let p = block_on(PromotionService::create_promotion_full(&store, &sink, &owner, req, b"pep", 1_000)).expect("p");
    let b = block_on(CodeBatchOps::generate_code_batch(&store, &sink, &owner, CreateCodeBatchRequest { promotion_id: p.promotion.id.clone(), pattern: "UNI-%s%s%d%d".into(), requested_count: 1, per_code_usage_limit: 1, hold_ttl_ms: 60_000 }, b"pep", &master, 1_100)).expect("batch");
    let raw = block_on(CodeBatchOps::export_batch_codes_unsealed(&store, &owner, &b.id, &master, 10, 0)).expect("exp").pop().expect("1").1;

    block_on(CodeBatchOps::hold_batch_code_for_cart(&store, &sink, &sf, &p.promotion.id, &raw, "cart_a", 60_000, b"pep", 1_200)).expect("hold");
    let held_err = block_on(CodeBatchOps::hold_batch_code_for_cart(&store, &sink, &sf, &p.promotion.id, &raw, "cart_b", 60_000, b"pep", 1_300));
    let miss_err = block_on(CodeBatchOps::hold_batch_code_for_cart(&store, &sink, &sf, &p.promotion.id, "UNI-XXXX", "cart_b", 60_000, b"pep", 1_300));
    assert!(matches!(held_err, Err(EngineError::Validation { code: "PROMOTION_NOT_APPLICABLE", .. })));
    assert!(matches!(miss_err, Err(EngineError::Validation { code: "PROMOTION_NOT_APPLICABLE", .. })));
}

#[test]
fn validators_reject_negative_amounts_bad_dates_and_negative_eval_lines() {
    let store = setup_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());

    let c1 = CampaignCrudOps::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "N".into(), description: None, campaign_identifier: "N1".into(),
            restore_budget_on_return: false, starts_at_ms: None, ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Spend, currency_code: Some("INR".into()),
                allow_fx_conversion: false, attribute_key: None,
                limit_minor: Some(-100), limit_per_attr_minor: None,
            }),
            metadata: Value::Null,
        },
        1_000,
    );
    assert!(matches!(block_on(c1), Err(EngineError::Validation { .. })));

    let c2 = CampaignCrudOps::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "D".into(), description: None, campaign_identifier: "D1".into(),
            restore_budget_on_return: false, starts_at_ms: Some(5_000), ends_at_ms: Some(1_000),
            budget: None, metadata: Value::Null,
        },
        1_000,
    );
    assert!(matches!(block_on(c2), Err(EngineError::Validation { .. })));

    let mut bp = sample_create_promo_req(
        "NEGV", PromotionLane::OrderBasket, CostBearer::Seller, 0, true, CalcKind::Fixed, (-50, 0),
    );
    assert!(matches!(
        block_on(PromotionService::create_promotion_full(&store, &sink, &owner, bp.clone(), b"pep", 1_000)),
        Err(EngineError::Validation { .. })
    ));
    bp.app_method.as_mut().expect("am").value_minor = 500;
    bp.app_method.as_mut().expect("am").max_discount_minor = Some(-1);
    assert!(matches!(
        block_on(PromotionService::create_promotion_full(&store, &sink, &owner, bp.clone(), b"pep", 1_000)),
        Err(EngineError::Validation { .. })
    ));
    bp.app_method.as_mut().expect("am").max_discount_minor = None;
    bp.starts_at_ms = Some(9_000);
    bp.ends_at_ms = Some(1_000);
    assert!(matches!(
        block_on(PromotionService::create_promotion_full(&store, &sink, &owner, bp.clone(), b"pep", 1_000)),
        Err(EngineError::Validation { .. })
    ));
    bp.starts_at_ms = None;
    bp.ends_at_ms = None;
    bp.tier_slabs.push(CreateTierSlabInput {
        currency_code: Some("INR".into()), slab_kind: crate::models::SlabKind::Quantity,
        min_val: -1, max_val: None, calc_kind: crate::models::SlabCalcKind::PercentBps,
        value: 500, free_variant_id: None, is_recursive: false, apply_recursion_over: 0,
        recurse_every_qty: 0, round_free_qty: true, sort_order: 0,
    });
    assert!(matches!(
        block_on(PromotionService::create_promotion_full(&store, &sink, &owner, bp, b"pep", 1_000)),
        Err(EngineError::Validation { .. })
    ));

    let mut bad_e = eval_ctx(&shop, None);
    bad_e.lines.first_mut().expect("line").quantity = -2;
    assert!(matches!(
        block_on(PromotionService::evaluate_cart_authoritative(&store, &owner, &bad_e, &HashMap::new(), None, b"pep")),
        Err(EngineError::Validation { .. })
    ));
    let mut bad_e2 = eval_ctx(&shop, None);
    bad_e2.lines.first_mut().expect("line").unit_price_minor = -10;
    assert!(matches!(
        block_on(PromotionService::evaluate_cart_authoritative(&store, &owner, &bad_e2, &HashMap::new(), None, b"pep")),
        Err(EngineError::Validation { .. })
    ));
}

#[test]
fn soft_delete_campaign_cascades_budget_and_strategy_rbac_preserves_created_at() {
    let store = setup_store();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());

    let (camp, _) = block_on(CampaignCrudOps::create_campaign(
        &store, &sink, &owner,
        CreateCampaignRequest {
            seller_id: None, name: "Del".into(), description: None, campaign_identifier: "DEL1".into(),
            restore_budget_on_return: false, starts_at_ms: None, ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Spend, currency_code: Some("INR".into()),
                allow_fx_conversion: false, attribute_key: None,
                limit_minor: Some(10_000), limit_per_attr_minor: None,
            }),
            metadata: Value::Null,
        },
        1_000,
    ))
    .expect("camp");

    block_on(CampaignCrudOps::soft_delete_campaign(&store, &sink, &owner, &camp.id, camp.version, 2_000))
        .expect("soft delete");
    let row = block_on(store.query_one_opt(
        "SELECT COUNT(*) AS cnt FROM campaign_budgets WHERE shop_id = ? AND campaign_id = ? AND deleted_at_ms IS NULL",
        vec![(&shop).into(), (&camp.id).into()],
    ))
    .expect("row")
    .expect("map");
    assert_eq!(row.get("cnt").and_then(Value::as_i64), Some(0), "campaign_budgets must be soft deleted");

    let staff = RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(), shop_id: shop, role_id: RoleId::new(),
            is_owner: false, permissions: vec!["strategy_rule:update".into()],
        },
        CurrencyCode::INR, SubscriptionState::Active,
    )
    .expect("staff");
    let mut rule_req = UpsertStrategyRuleRequest {
        id: None, expected_version: None, name: "Rule1".into(),
        rule_kind: StrategyRuleKind::PaymentCustomization, match_mode: StrategyMatchMode::All,
        conditions: vec![StrategyCondition::SubtotalGtePaise { amount: 1_000 }],
        extended_ast: None, action: StrategyAction::RequireAdvanceCodPct { min_pct: 10 },
        priority: 10, is_active: true,
    };
    let forb = block_on(PromotionService::upsert_strategy_rule_occ(&store, &sink, &staff, rule_req.clone(), 1_000));
    assert!(matches!(forb, Err(EngineError::Forbidden { .. })), "create requires create perm, got {forb:?}");

    let created = block_on(PromotionService::upsert_strategy_rule_occ(&store, &sink, &owner, rule_req.clone(), 1_000))
        .expect("created");
    rule_req.id = Some(created.id);
    rule_req.expected_version = Some(created.version);
    rule_req.name = "Rule1b".into();
    rule_req.priority = 15;
    let updated = block_on(PromotionService::upsert_strategy_rule_occ(&store, &sink, &owner, rule_req, 5_000))
        .expect("updated");
    assert_eq!(updated.created_at_ms, 1_000, "created_at_ms must be preserved");
    assert_eq!(updated.updated_at_ms, 5_000);
}
