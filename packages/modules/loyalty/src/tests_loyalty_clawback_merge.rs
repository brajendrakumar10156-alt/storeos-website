//! Real SQLite TDD tests for `storeos-loyalty` Order Clawbacks (`ALLOW_NEGATIVE_DEBT` +
//! Automatic Debt Settlement + `BLOCK_CANCEL_IF_SPENT`), Rolling Tier Downgrade & Customer Merge.
#![allow(clippy::expect_used)]

use crate::inputs::{
    AdjustLoyaltyPointsInput, AuthorizeLoyaltyHoldInput, AwardOrderLoyaltyPointsInput,
    ProcessLoyaltyClawbackInput, RedeemLoyaltyRewardInput, SaveLoyaltyProgramInput,
    SaveLoyaltyRewardInput, SaveLoyaltyRuleInput, SaveLoyaltyTierInput,
};
use crate::models::{ClawbackPolicy, LoyaltyEarnTrigger, LoyaltyRewardKind, LoyaltyRuleKind, LoyaltyTxKind};
use crate::service::LoyaltyService;
use crate::test_sqlite::{owner_ctx, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use serde_json::Map;
use storeos_customer::inputs::CreateCustomerInput;
use storeos_customer::pii_crypto::CustomerPiiKeys;
use storeos_customer::CustomerService;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, OrderId, SecretString, ShopId};

#[test]
fn tdd_loyalty_clawback_debt_settlement_block_policy_downgrade_and_merge() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let now = 1_763_000_000_000_i64;
    block_on(LoyaltyService::apply_migrations(&store, now)).expect("loy mig");
    block_on(CustomerService::apply_migrations(&store, now)).expect("cust mig");
    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("cust_dek_key_32_bytes_secret_t6_02".to_string()),
        SecretString::new("cust_hmac_key_32_bytes_secret_t6_2".to_string()),
    )
    .expect("keys");
    let cust = block_on(CustomerService::create_customer(
        &store,
        &sink,
        &owner,
        &pii_keys,
        CreateCustomerInput {
            email: Some("meera@example.in".to_string()),
            phone: Some("+919822233344".to_string()),
            first_name: Some("Meera".to_string()),
            last_name: Some("Nair".to_string()),
            email_verified: true,
            phone_verified: true,
            ..Default::default()
        },
        now,
    ))
    .expect("cust");
    let prog = block_on(LoyaltyService::save_program(
        &store,
        &sink,
        &owner,
        SaveLoyaltyProgramInput {
            program_id: None, currency_code: CurrencyCode::INR, name: "Claw Club".to_string(),
            points_label: "Pts".to_string(), is_active: true, is_default: true,
            earn_points_per_unit: 1, spend_unit_minor: 400, min_order_minor: 1_000,
            redemption_value_per_point_minor: 50, min_redeem_points: 10, max_redeem_bps: 5_000,
            exclude_tax: true, exclude_shipping: true, exclude_giftcard_purchase: true,
            exclude_credit_tender: true, point_expiry_days: Some(60), hold_ttl_ms: Some(900_000),
            clawback_policy: ClawbackPolicy::AllowNegativeDebt,
            earn_trigger_prepaid: Some(LoyaltyEarnTrigger::OnPaid),
            earn_trigger_cod: Some(LoyaltyEarnTrigger::OnDelivered),
            tier_eval_window_days: Some(90), allow_tier_downgrade: true,
        },
        now + 1,
    ))
    .expect("prog");
    block_on(LoyaltyService::save_tier(
        &store, &sink, &owner,
        SaveLoyaltyTierInput {
            program_id: prog.id.clone(), slug: "bronze".to_string(), name: "Bronze".to_string(),
            rank_order: 0, min_spend_minor: 0, earn_multiplier_bps: 10_000,
            extra_perks: Map::new(), badge_color: None,
        },
        now + 2,
    )).expect("bronze");
    block_on(LoyaltyService::save_tier(
        &store, &sink, &owner,
        SaveLoyaltyTierInput {
            program_id: prog.id.clone(), slug: "silver".to_string(), name: "Silver".to_string(),
            rank_order: 1, min_spend_minor: 30_000, earn_multiplier_bps: 10_000,
            extra_perks: Map::new(), badge_color: None,
        },
        now + 3,
    )).expect("silver");

    // 1. Order 1 earns 100 pts (spend 40_000 -> Silver). Customer spends 80 pts -> 20 left.
    let ord1 = OrderId::new();
    let earned1 = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: Some(prog.id.clone()), customer_id: cust.id.clone(), order_id: ord1.clone(),
            currency_code: CurrencyCode::INR, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 40_000, discount_minor: 0, tax_minor: 0, shipping_minor: 0,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0, category_slugs: vec![],
            idempotency_key: "c-ord-1".to_string(),
        },
        now + 10,
    )).expect("ord1");
    assert_eq!(earned1.tier_upgraded_to.as_deref(), Some("silver"));
    let h = block_on(LoyaltyService::authorize_hold(
        &store, &sink, &owner,
        AuthorizeLoyaltyHoldInput {
            program_id: Some(prog.id.clone()), customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
            holder_type: "ORDER".to_string(), holder_id: "o2".to_string(), points_requested: 80,
            order_payable_minor: 10_000, idempotency_key: "h-spend-80".to_string(), ttl_ms_override: None,
        },
        now + 20,
    )).expect("h80");
    block_on(LoyaltyService::capture_hold(&store, &sink, &owner, &h.id, now + 25)).expect("cap80");

    // 2. Cancel Order 1: revokes 100 pts -> 20 clawed + 80 negative debt, Silver -> Bronze downgrade!
    let claw = block_on(LoyaltyService::process_order_clawback(
        &store, &sink, &owner,
        ProcessLoyaltyClawbackInput {
            program_id: Some(prog.id.clone()), customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
            order_id: ord1, revoke_earned_points: 100, restore_redeemed_points: 0, reverse_spend_minor: 40_000,
            reason: "Order cancelled after partial point spend".to_string(), idempotency_key: "claw-1".to_string(),
        },
        now + 30,
    )).expect("clawback");
    assert_eq!(claw.added_debt_points, 80);
    assert_eq!(claw.account.debt_points, 80);
    assert_eq!(claw.account.points_balance, 0);
    assert_eq!(claw.account.available_points, 0);
    assert_eq!(claw.tier_downgraded_to.as_deref(), Some("bronze"));
    let cust_clamped = block_on(CustomerService::retrieve_customer(&store, &owner, &pii_keys, &cust.id))
        .expect("synced clamped 0");
    assert_eq!(cust_clamped.loyalty_points, 0);
    assert_eq!(cust_clamped.loyalty_tier.as_deref(), Some("bronze"));

    // 3. Next order earns 120 pts -> auto-settles 80 debt + credits net 40 pts!
    let ord3 = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: Some(prog.id.clone()), customer_id: cust.id.clone(), order_id: OrderId::new(),
            currency_code: CurrencyCode::INR, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 48_000, discount_minor: 0, tax_minor: 0, shipping_minor: 0,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0, category_slugs: vec![],
            idempotency_key: "c-ord-3".to_string(),
        },
        now + 40,
    )).expect("ord3 settle debt");
    assert_eq!(ord3.debt_settled_points, 80);
    assert_eq!(ord3.net_credited_points, 40);
    assert_eq!(ord3.account.debt_points, 0);
    assert_eq!(ord3.account.available_points, 40);
    let txs = block_on(LoyaltyService::list_transactions(&store, &owner, &ord3.account.id, 20)).expect("txs");
    assert!(txs.iter().any(|t| t.tx_kind == LoyaltyTxKind::DebtSettle && t.points_delta == 80));

    // 4. BLOCK_CANCEL_IF_SPENT rejects clawback when earned points already spent
    let usd_prog = block_on(LoyaltyService::save_program(
        &store, &sink, &owner,
        SaveLoyaltyProgramInput {
            program_id: None, currency_code: CurrencyCode::USD, name: "USD Block".to_string(),
            points_label: "Pts".to_string(), is_active: true, is_default: true,
            earn_points_per_unit: 1, spend_unit_minor: 100, min_order_minor: 100,
            redemption_value_per_point_minor: 10, min_redeem_points: 5, max_redeem_bps: 10_000,
            exclude_tax: false, exclude_shipping: false, exclude_giftcard_purchase: false,
            exclude_credit_tender: false, point_expiry_days: None, hold_ttl_ms: None,
            clawback_policy: ClawbackPolicy::BlockCancelIfSpent,
            earn_trigger_prepaid: Some(LoyaltyEarnTrigger::OnPaid),
            earn_trigger_cod: Some(LoyaltyEarnTrigger::OnDelivered),
            tier_eval_window_days: None, allow_tier_downgrade: false,
        },
        now + 50,
    )).expect("usd prog");
    let ord_usd = OrderId::new();
    block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: Some(usd_prog.id.clone()), customer_id: cust.id.clone(), order_id: ord_usd.clone(),
            currency_code: CurrencyCode::USD, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 5_000, discount_minor: 0, tax_minor: 0, shipping_minor: 0,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0, category_slugs: vec![],
            idempotency_key: "usd-o1".to_string(),
        },
        now + 55,
    )).expect("usd earn");
    let h_usd = block_on(LoyaltyService::authorize_hold(
        &store, &sink, &owner,
        AuthorizeLoyaltyHoldInput {
            program_id: Some(usd_prog.id.clone()), customer_id: cust.id.clone(), currency_code: CurrencyCode::USD,
            holder_type: "ORDER".to_string(), holder_id: "usd_o2".to_string(), points_requested: 10,
            order_payable_minor: 5_000, idempotency_key: "usd-h1".to_string(), ttl_ms_override: None,
        },
        now + 60,
    )).expect("usd hold");
    block_on(LoyaltyService::capture_hold(&store, &sink, &owner, &h_usd.id, now + 61)).expect("usd cap");
    assert!(matches!(
        block_on(LoyaltyService::process_order_clawback(
            &store, &sink, &owner,
            ProcessLoyaltyClawbackInput {
                program_id: Some(usd_prog.id), customer_id: cust.id.clone(), currency_code: CurrencyCode::USD,
                order_id: ord_usd, revoke_earned_points: 50, restore_redeemed_points: 0, reverse_spend_minor: 5_000,
                reason: "Block spent test".to_string(), idempotency_key: "usd-claw".to_string(),
            },
            now + 65,
        )),
        Err(EngineError::Validation { code: "LOYALTY_POINTS_ALREADY_REDEEMED", .. })
    ));

    // 5. Guest-to-Customer Account Merge transfers FIFO lots + spend window -> upgrades target tier!
    let guest_cust = CustomerId::new();
    let target_cust = CustomerId::new();
    block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: Some(prog.id.clone()), customer_id: guest_cust.clone(), order_id: OrderId::new(),
            currency_code: CurrencyCode::INR, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 20_000, discount_minor: 0, tax_minor: 0, shipping_minor: 0,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0, category_slugs: vec![],
            idempotency_key: "m-src".to_string(),
        },
        now + 70,
    )).expect("src earn 50");
    block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: Some(prog.id.clone()), customer_id: target_cust.clone(), order_id: OrderId::new(),
            currency_code: CurrencyCode::INR, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 12_000, discount_minor: 0, tax_minor: 0, shipping_minor: 0,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0, category_slugs: vec![],
            idempotency_key: "m-tgt".to_string(),
        },
        now + 75,
    )).expect("tgt earn 30");

    let merged = block_on(LoyaltyService::merge_customer_accounts(
        &store, &sink, &owner, Some(&prog.id), &guest_cust, &target_cust, CurrencyCode::INR, now + 80,
    )).expect("merge");
    assert_eq!(merged.transferred_lots, 1);
    assert_eq!(merged.merged_points, 50);
    assert_eq!(merged.target_account.available_points, 80);
    assert_eq!(merged.target_account.current_tier_slug.as_deref(), Some("silver"));

    // 6. Checkpoint 2 regressions:
    // (a) save_program update with is_default=true (existing default -> update & promote secondary -> default)
    let updated_prog = block_on(LoyaltyService::save_program(
        &store, &sink, &owner,
        SaveLoyaltyProgramInput {
            program_id: Some(prog.id.clone()), currency_code: CurrencyCode::INR,
            name: "Claw Club V2".to_string(), points_label: "Pts".to_string(),
            is_active: true, is_default: true, earn_points_per_unit: 1, spend_unit_minor: 400,
            min_order_minor: 1_000, redemption_value_per_point_minor: 50, min_redeem_points: 10,
            max_redeem_bps: 5_000, exclude_tax: true, exclude_shipping: true,
            exclude_giftcard_purchase: true, exclude_credit_tender: true,
            point_expiry_days: Some(60), hold_ttl_ms: Some(900_000),
            clawback_policy: ClawbackPolicy::AllowNegativeDebt,
            earn_trigger_prepaid: Some(LoyaltyEarnTrigger::OnPaid),
            earn_trigger_cod: Some(LoyaltyEarnTrigger::OnDelivered),
            tier_eval_window_days: Some(90), allow_tier_downgrade: true,
        },
        now + 90,
    )).expect("update existing default program must not OCC fail");
    assert_eq!(updated_prog.name, "Claw Club V2");
    let promoted = block_on(LoyaltyService::save_program(
        &store, &sink, &owner,
        SaveLoyaltyProgramInput {
            program_id: None, currency_code: CurrencyCode::INR,
            name: "INR Secondary".to_string(), points_label: "Stars".to_string(),
            is_active: true, is_default: false, earn_points_per_unit: 1, spend_unit_minor: 500,
            min_order_minor: 1_000, redemption_value_per_point_minor: 50, min_redeem_points: 10,
            max_redeem_bps: 5_000, exclude_tax: true, exclude_shipping: true,
            exclude_giftcard_purchase: true, exclude_credit_tender: true,
            point_expiry_days: Some(60), hold_ttl_ms: None,
            clawback_policy: ClawbackPolicy::AllowNegativeDebt,
            earn_trigger_prepaid: None, earn_trigger_cod: None,
            tier_eval_window_days: None, allow_tier_downgrade: false,
        },
        now + 91,
    )).expect("create secondary");
    let promoted = block_on(LoyaltyService::save_program(
        &store, &sink, &owner,
        SaveLoyaltyProgramInput {
            program_id: Some(promoted.id.clone()), currency_code: CurrencyCode::INR,
            name: "INR Secondary Default".to_string(), points_label: "Stars".to_string(),
            is_active: true, is_default: true, earn_points_per_unit: 1, spend_unit_minor: 500,
            min_order_minor: 1_000, redemption_value_per_point_minor: 50, min_redeem_points: 10,
            max_redeem_bps: 5_000, exclude_tax: true, exclude_shipping: true,
            exclude_giftcard_purchase: true, exclude_credit_tender: true,
            point_expiry_days: Some(60), hold_ttl_ms: None,
            clawback_policy: ClawbackPolicy::AllowNegativeDebt,
            earn_trigger_prepaid: None, earn_trigger_cod: None,
            tier_eval_window_days: None, allow_tier_downgrade: false,
        },
        now + 92,
    )).expect("promote non-default program cleanly");
    assert!(promoted.is_default);

    // (b) Inactive save_rule succeeds
    let inactive_rule = block_on(LoyaltyService::save_rule(
        &store, &sink, &owner,
        SaveLoyaltyRuleInput {
            program_id: prog.id.clone(), rule_kind: LoyaltyRuleKind::EventBonus,
            title: "Paused Bonus".to_string(), event_name: Some("paused".to_string()),
            conditions: Map::new(), bonus_points: 10, multiplier_bps: 10_000,
            max_points_cap: None, starts_at_ms: None, ends_at_ms: None,
            once_per_customer: false, is_active: false, priority: 99,
        },
        now + 93,
    )).expect("inactive rule save");
    assert!(!inactive_rule.is_active);

    // (c) Unswept expired lot cannot hold points or decrement limited reward stock; global sweep cleans merged empty lots
    let exp_cust = CustomerId::new();
    block_on(LoyaltyService::adjust_points_manual(
        &store, &sink, &owner,
        AdjustLoyaltyPointsInput {
            program_id: prog.id.clone(), customer_id: exp_cust.clone(),
            points_delta: 25, expires_at_ms: Some(now + 100),
            reason: "Short lot".to_string(), idempotency_key: "exp-short-25".to_string(),
        },
        now + 94,
    )).expect("short lot");
    let stock_rw = block_on(LoyaltyService::save_reward(
        &store, &sink, &owner,
        SaveLoyaltyRewardInput {
            program_id: prog.id.clone(), reward_kind: LoyaltyRewardKind::CheckoutCredit,
            title: "Limited 25pt".to_string(), points_cost: 25, reward_value_minor: 1_000,
            discount_bps: 0, discount_cap_minor: None, min_tier_rank: 0,
            stock_remaining: Some(1), is_active: true,
        },
        now + 95,
    )).expect("stock rw");
    assert!(matches!(
        block_on(LoyaltyService::redeem_reward(
            &store, &sink, &owner,
            RedeemLoyaltyRewardInput {
                reward_id: stock_rw.id, customer_id: exp_cust,
                holder_type: "CART".to_string(), holder_id: "c_exp_lot".to_string(),
                order_payable_minor: Some(10_000), idempotency_key: "rw-unswept-exp".to_string(),
            },
            now + 105,
        )),
        Err(EngineError::Validation { code: "INSUFFICIENT_LOYALTY_POINTS", .. })
    ));
    let swept_all = block_on(LoyaltyService::sweep_expired_point_lots(
        &store, &sink, &owner, None, now + 105,
    )).expect("global sweep without starvation");
    assert_eq!(swept_all, 25);
}
