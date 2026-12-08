#![allow(clippy::expect_used, clippy::indexing_slicing)]

use crate::build_router;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use crate::tests_phase1_helpers::{seed_owner_membership, seed_staff_membership};
use axum::http::{Method, StatusCode};
use serde_json::json;
use storeos_customer::{CompanyRole, ConsentPurpose, StoreCreditTxKind};
use storeos_kernel::types::{CurrencyCode, UserId, VariantId};
use storeos_loyalty::{ClawbackPolicy, LoyaltyRewardKind, LoyaltyRuleKind};
use storeos_pricing::{PriceListStatus, PriceListType, PriceRuleOperator};
use storeos_promotion::{
    BudgetType, CalcKind, PromoType, RuleScope, TargetType,
};

#[test]
fn admin_pricing_lists_rules_and_promotion_code_batches_e2e() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth = format!("Bearer {owner_jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let variant_id = VariantId::new();
        let (st_ps, ps_val) = call_json(
            &mut router, Method::POST, "/admin/price-sets", &h,
            Some(json!({
                "variant_id": variant_id,
                "title": "Handloom Kurta Base Price",
                "prices": [{
                    "currency_code": CurrencyCode::INR,
                    "amount_minor": 249_900,
                    "cost_minor": 120_000,
                    "rules": [{ "attribute": "region_id", "value": "reg_in", "operator": PriceRuleOperator::Eq }]
                }]
            })),
        ).await;
        assert_eq!(st_ps, StatusCode::CREATED, "create price_set: {ps_val}");
        let ps_id = json_str(&ps_val, &["data", "price_set", "id"]).expect("ps_id").to_string();

        let (st_ups, _) = call_json(
            &mut router, Method::POST, &format!("/admin/price-sets/{ps_id}/prices"), &h,
            Some(json!({ "prices": [{ "currency_code": CurrencyCode::INR, "amount_minor": 239_900 }] })),
        ).await;
        assert_eq!(st_ups, StatusCode::OK);

        let (st_hist, hist_val) = call_json(&mut router, Method::GET, &format!("/admin/price-sets/{ps_id}/history"), &h, None).await;
        assert_eq!(st_hist, StatusCode::OK, "price history: {hist_val}");

        let (st_pl, pl_val) = call_json(
            &mut router, Method::POST, "/admin/price-lists", &h,
            Some(json!({
                "title": "Diwali Sale",
                "list_type": PriceListType::Sale,
                "status": PriceListStatus::Active,
                "starts_at_ms": now - 10_000,
                "ends_at_ms": now + 86_400_000,
                "rules": [{ "attribute": "customer_group_id", "values": ["vip"] }]
            })),
        ).await;
        assert_eq!(st_pl, StatusCode::CREATED, "create price_list: {pl_val}");
        let pl_id = json_str(&pl_val, &["data", "id"]).expect("pl_id").to_string();

        let (st_plp, _) = call_json(
            &mut router, Method::POST, &format!("/admin/price-lists/{pl_id}/prices"), &h,
            Some(json!({ "items": [{ "price_set_id": ps_id, "price": { "currency_code": CurrencyCode::INR, "amount_minor": 199_900 } }] })),
        ).await;
        assert_eq!(st_plp, StatusCode::OK);

        let (st_pref, _) = call_json(
            &mut router, Method::PUT, "/admin/price-preferences", &h,
            Some(json!({ "attribute": "region_id", "value": "reg_in", "is_tax_inclusive": true, "default_tax_bps": 1200 })),
        ).await;
        assert_eq!(st_pref, StatusCode::OK);

        let (st_fxr, _) = call_json(
            &mut router, Method::PUT, "/admin/pricing/currency-rules", &h,
            Some(json!({ "currency_code": CurrencyCode::USD, "charm_ending_minor": 99, "fx_margin_bps": 200 })),
        ).await;
        assert_eq!(st_fxr, StatusCode::OK);

        let (st_calc, calc_val) = call_json(
            &mut router, Method::POST, "/admin/pricing/calculate", &h,
            Some(json!({
                "price_set_ids": [ps_id],
                "eval_ctx": { "currency_code": CurrencyCode::INR, "quantity": 1, "customer_group_ids": ["vip"] }
            })),
        ).await;
        assert_eq!(st_calc, StatusCode::OK, "calculate prices: {calc_val}");
        assert_eq!(calc_val["data"][0]["calculated_unit_minor"].as_i64(), Some(199_900));

        let (st_camp, camp_val) = call_json(
            &mut router, Method::POST, "/admin/campaigns", &h,
            Some(json!({
                "name": "Diwali Mega Campaign",
                "campaign_identifier": "DIWALI26",
                "budget": { "budget_type": BudgetType::Spend, "currency_code": "INR", "limit_minor": 500_000 }
            })),
        ).await;
        assert_eq!(st_camp, StatusCode::CREATED, "create campaign: {camp_val}");
        let camp_id = json_str(&camp_val, &["data", "campaign", "id"]).expect("camp_id").to_string();

        let (st_prom, prom_val) = call_json(
            &mut router, Method::POST, "/admin/promotions", &h,
            Some(json!({
                "campaign_id": camp_id,
                "code": "FEST15",
                "promo_type": PromoType::Standard,
                "is_automatic": false,
                "app_method": {
                    "calc_kind": CalcKind::Percentage,
                    "target_type": TargetType::Order,
                    "rate_bps": 1500,
                    "currency_code": "INR"
                },
                "rules": [{ "scope": RuleScope::Rule, "attribute": "currency_code", "operator": "eq", "values": ["INR"] }]
            })),
        ).await;
        assert_eq!(st_prom, StatusCode::CREATED, "create promotion: {prom_val}");
        let prom_id = json_str(&prom_val, &["data", "promotion", "id"]).expect("prom_id").to_string();

        let (st_batch, batch_val) = call_json(
            &mut router, Method::POST, &format!("/admin/promotions/{prom_id}/code-batches"), &h,
            Some(json!({ "pattern": "DIW-%s%d", "requested_count": 3 })),
        ).await;
        assert_eq!(st_batch, StatusCode::CREATED, "code batch: {batch_val}");
        let dumped = serde_json::to_string(&batch_val).expect("ser");
        assert!(!dumped.contains("sealed_secret") && !dumped.contains("code_hmac"));

        let (st_list_p, _) = call_json(&mut router, Method::GET, "/admin/promotions", &h, None).await;
        assert_eq!(st_list_p, StatusCode::OK);
    });
}

#[test]
fn admin_customer_company_credit_gift_card_loyalty_and_subs_lifecycle() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let h_owner = [("authorization", format!("Bearer {owner_jwt}"))];
        let h = [("authorization", h_owner[0].1.as_str())];

        let staff_uid = UserId::new();
        seed_staff_membership(&state, &shop, &staff_uid, "support", r#"["customer:read","customer:update"]"#, now).await;
        let staff_jwt = mint_test_jwt(&state, "user", staff_uid.as_str(), None, Some(&shop), now);
        let h_staff = [("authorization", format!("Bearer {staff_jwt}"))];
        let h_st = [("authorization", h_staff[0].1.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_cu, cu_val) = call_json(
            &mut router, Method::POST, "/admin/customers", &h,
            Some(json!({ "email": "aarav@example.com", "phone": "+919876543210", "first_name": "Aarav" })),
        ).await;
        assert_eq!(st_cu, StatusCode::CREATED, "create customer: {cu_val}");
        let cid = json_str(&cu_val, &["data", "id"]).expect("cid").to_string();

        // Staff WITHOUT customers_pii:read MUST receive redacted PII!
        let (st_cu_st, cu_st_val) = call_json(&mut router, Method::GET, &format!("/admin/customers/{cid}"), &h_st, None).await;
        assert_eq!(st_cu_st, StatusCode::OK, "staff read customer: {cu_st_val}");
        assert!(cu_st_val["data"]["email"].is_null());

        let (st_grp, grp_val) = call_json(
            &mut router, Method::POST, "/admin/customer-groups", &h,
            Some(json!({ "name": "B2B VIP Buyers" })),
        ).await;
        assert_eq!(st_grp, StatusCode::CREATED);
        let gid = json_str(&grp_val, &["data", "id"]).expect("gid").to_string();
        let (st_gm, _) = call_json(&mut router, Method::POST, &format!("/admin/customer-groups/{gid}/members"), &h, Some(json!({ "customer_ids": [cid] }))).await;
        assert_eq!(st_gm, StatusCode::OK);

        let (st_sc, _) = call_json(
            &mut router, Method::POST, &format!("/admin/customers/{cid}/store-credit"), &h,
            Some(json!({ "currency_code": CurrencyCode::INR, "tx_kind": StoreCreditTxKind::Credit, "amount_minor": 50_000, "reason": "Welcome credit" })),
        ).await;
        assert_eq!(st_sc, StatusCode::OK);

        let (st_con, _) = call_json(
            &mut router, Method::POST, &format!("/admin/customers/{cid}/consents"), &h,
            Some(json!({ "purpose": ConsentPurpose::MarketingEmail, "granted": true, "policy_version": "v1", "policy_snapshot_hash": "abc123" })),
        ).await;
        assert_eq!(st_con, StatusCode::CREATED);

        let (st_comp, comp_val) = call_json(
            &mut router, Method::POST, "/admin/companies", &h,
            Some(json!({ "name": "Aarav Textiles Pvt Ltd", "credit_limit_minor": 200_000 })),
        ).await;
        assert_eq!(st_comp, StatusCode::CREATED, "create company: {comp_val}");
        let comp_id = json_str(&comp_val, &["data", "id"]).expect("comp_id").to_string();

        let (st_cm, _) = call_json(&mut router, Method::POST, &format!("/admin/companies/{comp_id}/members"), &h, Some(json!({ "customer_id": cid, "role": CompanyRole::Buyer }))).await;
        assert_eq!(st_cm, StatusCode::CREATED);
        let (st_auth, _) = call_json(&mut router, Method::POST, &format!("/admin/companies/{comp_id}/credit/authorize"), &h, Some(json!({ "customer_id": cid, "amount_minor": 50_000 }))).await;
        assert_eq!(st_auth, StatusCode::OK);
        let (_, comp_get) = call_json(&mut router, Method::GET, &format!("/admin/companies/{comp_id}"), &h, None).await;
        let comp_ver = comp_get["data"]["version"].as_i64().unwrap_or(1);
        let (st_rep, rep_val) = call_json(&mut router, Method::POST, &format!("/admin/companies/{comp_id}/credit/repay"), &h, Some(json!({ "expected_version": comp_ver, "amount_minor": 25_000 }))).await;
        assert_eq!(st_rep, StatusCode::OK, "repay credit: {rep_val}");

        // Gift Cards
        let (st_pol, _) = call_json(&mut router, Method::PUT, "/admin/gift-cards/policy", &h, Some(json!({ "allow_stacking": true }))).await;
        assert_eq!(st_pol, StatusCode::OK);
        let (st_des, _) = call_json(&mut router, Method::POST, "/admin/gift-cards/designs", &h, Some(json!({ "name": "Diwali Card", "background_color": "#111111", "text_color": "#ffffff", "accent_color": "#f59e0b" }))).await;
        assert_eq!(st_des, StatusCode::CREATED);
        let (st_gc, gc_val) = call_json(&mut router, Method::POST, "/admin/gift-cards", &h, Some(json!({ "currency_code": CurrencyCode::INR, "initial_amount_minor": 100_000 }))).await;
        assert_eq!(st_gc, StatusCode::CREATED, "issue gift card: {gc_val}");
        let gc_id = gc_val["data"][0]["card"]["id"].as_str().expect("gc_id").to_string();
        let (st_top, _) = call_json(&mut router, Method::POST, &format!("/admin/gift-cards/{gc_id}/top-up"), &h, Some(json!({ "amount_minor": 20_000, "reason": "Bonus", "idempotency_key": "gc_top_1" }))).await;
        assert_eq!(st_top, StatusCode::OK);

        // Loyalty
        let (st_lp, lp_val) = call_json(
            &mut router, Method::PUT, "/admin/loyalty/program", &h,
            Some(json!({
                "currency_code": CurrencyCode::INR, "name": "Club Rewards", "points_label": "Coins",
                "is_active": true, "is_default": true, "earn_points_per_unit": 1, "spend_unit_minor": 10_000,
                "min_order_minor": 0, "redemption_value_per_point_minor": 100, "min_redeem_points": 1,
                "max_redeem_bps": 5000, "exclude_tax": false, "exclude_shipping": false,
                "exclude_giftcard_purchase": true, "exclude_credit_tender": false,
                "clawback_policy": ClawbackPolicy::AllowNegativeDebt
            })),
        ).await;
        assert_eq!(st_lp, StatusCode::OK, "save loyalty program: {lp_val}");
        let pid = json_str(&lp_val, &["data", "id"]).expect("lp_id").to_string();
        let (st_tier0, tier0_val) = call_json(&mut router, Method::POST, "/admin/loyalty/tiers", &h, Some(json!({ "program_id": pid, "slug": "bronze", "name": "Bronze", "rank_order": 0, "min_spend_minor": 0, "earn_multiplier_bps": 10000 }))).await;
        assert_eq!(st_tier0, StatusCode::CREATED, "bronze tier: {tier0_val}");
        let (st_tier, tier_val) = call_json(&mut router, Method::POST, "/admin/loyalty/tiers", &h, Some(json!({ "program_id": pid, "slug": "gold", "name": "Gold", "rank_order": 1, "min_spend_minor": 100_000, "earn_multiplier_bps": 12000 }))).await;
        assert_eq!(st_tier, StatusCode::CREATED, "gold tier: {tier_val}");
        let (st_rule, rule_val) = call_json(&mut router, Method::POST, "/admin/loyalty/rules", &h, Some(json!({ "program_id": pid, "rule_kind": LoyaltyRuleKind::EventBonus, "title": "Signup", "bonus_points": 50, "multiplier_bps": 10000, "is_active": true, "priority": 1 }))).await;
        assert_eq!(st_rule, StatusCode::CREATED, "save rule: {rule_val}");
        let (st_rew, rew_val) = call_json(&mut router, Method::POST, "/admin/loyalty/rewards", &h, Some(json!({ "program_id": pid, "reward_kind": LoyaltyRewardKind::CheckoutCredit, "title": "Rs10 Off", "points_cost": 10, "reward_value_minor": 1000, "discount_bps": 0, "min_tier_rank": 0, "is_active": true }))).await;
        assert_eq!(st_rew, StatusCode::CREATED, "save reward: {rew_val}");
        let (st_adj, adj_val) = call_json(&mut router, Method::POST, "/admin/loyalty/adjust", &h, Some(json!({ "program_id": pid, "customer_id": cid, "points_delta": 100, "reason": "Manual grant", "idempotency_key": "loy_adj_1" }))).await;
        assert_eq!(st_adj, StatusCode::OK, "adjust loyalty: {adj_val}");
        let (st_lsum, lsum_val) = call_json(&mut router, Method::GET, &format!("/admin/loyalty/customers/{cid}/summary"), &h, None).await;
        assert_eq!(st_lsum, StatusCode::OK, "loyalty summary: {lsum_val}");

        let (st_gdpr, _) = call_json(&mut router, Method::GET, &format!("/admin/customers/{cid}/gdpr-export"), &h, None).await;
        assert_eq!(st_gdpr, StatusCode::OK);
    });
}
