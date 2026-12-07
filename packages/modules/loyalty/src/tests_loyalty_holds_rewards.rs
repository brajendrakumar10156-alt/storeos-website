//! Real SQLite TDD tests for `storeos-loyalty` Holds, FIFO Lot Burn,
//! Auto-Expiry Sweep, Pre-Tax Coupon/FreeShipping Rewards & Store Credit Conversion.
#![allow(clippy::expect_used)]

use crate::inputs::{
    AdjustLoyaltyPointsInput, AuthorizeLoyaltyHoldInput, AwardOrderLoyaltyPointsInput,
    RedeemLoyaltyRewardInput, SaveLoyaltyProgramInput, SaveLoyaltyRewardInput,
    SaveLoyaltyTierInput,
};
use crate::models::{ClawbackPolicy, LoyaltyEarnTrigger, LoyaltyHoldStatus, LoyaltyRewardKind};
use crate::repository::LoyaltyRepository;
use crate::service::LoyaltyService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use crate::validators::DAY_MS;
use futures::executor::block_on;
use serde_json::Map;
use storeos_customer::inputs::CreateCustomerInput;
use storeos_customer::pii_crypto::CustomerPiiKeys;
use storeos_customer::CustomerService;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{
    CurrencyCode, CustomerId, EngineError, OrderId, SecretString, ShopId,
};

#[test]
fn tdd_loyalty_fifo_holds_expiry_sweep_rewards_and_store_credit_conversion() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let now = 1_762_000_000_000_i64;
    block_on(LoyaltyService::apply_migrations(&store, now)).expect("loy mig");
    block_on(CustomerService::apply_migrations(&store, now)).expect("cust mig");
    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("cust_dek_key_32_bytes_secret_t6_01".to_string()),
        SecretString::new("cust_hmac_key_32_bytes_secret_t6_1".to_string()),
    )
    .expect("keys");
    let cust = block_on(CustomerService::create_customer(
        &store,
        &sink,
        &owner,
        &pii_keys,
        CreateCustomerInput {
            email: Some("rohan@example.in".to_string()),
            phone: Some("+919811122233".to_string()),
            first_name: Some("Rohan".to_string()),
            last_name: Some("Verma".to_string()),
            email_verified: true,
            phone_verified: true,
            ..Default::default()
        },
        now,
    ))
    .expect("cust");
    let sf_self = storefront_ctx(shop.clone(), Some(cust.id.clone()));
    let sf_other = storefront_ctx(shop.clone(), Some(CustomerId::new()));

    let prog = block_on(LoyaltyService::save_program(
        &store,
        &sink,
        &owner,
        SaveLoyaltyProgramInput {
            program_id: None,
            currency_code: CurrencyCode::INR,
            name: "Royale Club".to_string(),
            points_label: "Stars".to_string(),
            is_active: true,
            is_default: true,
            earn_points_per_unit: 1,
            spend_unit_minor: 400,
            min_order_minor: 1_000,
            redemption_value_per_point_minor: 50,
            min_redeem_points: 10,
            max_redeem_bps: 5_000,
            exclude_tax: true,
            exclude_shipping: true,
            exclude_giftcard_purchase: true,
            exclude_credit_tender: true,
            point_expiry_days: Some(60),
            hold_ttl_ms: Some(900_000),
            clawback_policy: ClawbackPolicy::AllowNegativeDebt,
            earn_trigger_prepaid: Some(LoyaltyEarnTrigger::OnPaid),
            earn_trigger_cod: Some(LoyaltyEarnTrigger::OnDelivered),
            tier_eval_window_days: Some(90),
            allow_tier_downgrade: true,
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

    // Lot 1 (earliest expiry +5d): 40 pts; Lot 2 (+60d): 100 pts (spend 40_000 upgrades to Silver!)
    block_on(LoyaltyService::adjust_points_manual(
        &store, &sink, &owner,
        AdjustLoyaltyPointsInput {
            program_id: prog.id.clone(), customer_id: cust.id.clone(),
            points_delta: 40, expires_at_ms: Some(now + 5 * DAY_MS),
            reason: "Early expiry promo".to_string(), idempotency_key: "lot-early-40".to_string(),
        },
        now + 10,
    )).expect("lot 1");
    let ord_res = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: Some(prog.id.clone()), customer_id: cust.id.clone(), order_id: OrderId::new(),
            currency_code: CurrencyCode::INR, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 40_000, discount_minor: 0, tax_minor: 0, shipping_minor: 0,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 0, category_slugs: vec![],
            idempotency_key: "ord-earn-100".to_string(),
        },
        now + 20,
    )).expect("lot 2");
    assert_eq!(ord_res.account.available_points, 140);

    // Cross-customer hold forbidden
    assert!(matches!(
        block_on(LoyaltyService::authorize_hold(
            &store, &sink, &sf_other,
            AuthorizeLoyaltyHoldInput {
                program_id: None, customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
                holder_type: "CART".to_string(), holder_id: "c1".to_string(), points_requested: 20,
                order_payable_minor: 20_000, idempotency_key: "x-cust".to_string(), ttl_ms_override: None,
            },
            now + 25,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Authorize short-lived 50-pt hold -> expires -> next authorize sweeps it cleanly!
    let h_exp = block_on(LoyaltyService::authorize_hold(
        &store, &sink, &sf_self,
        AuthorizeLoyaltyHoldInput {
            program_id: None, customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
            holder_type: "CART".to_string(), holder_id: "c_exp".to_string(), points_requested: 50,
            order_payable_minor: 20_000, idempotency_key: "h-short".to_string(), ttl_ms_override: Some(60_000),
        },
        now + 30,
    )).expect("short hold");
    assert_eq!(h_exp.status, LoyaltyHoldStatus::Held);
    assert!(matches!(
        block_on(LoyaltyService::capture_hold(&store, &sink, &sf_self, &h_exp.id, now + 100_000)),
        Err(EngineError::Validation { code: "LOYALTY_HOLD_EXPIRED", .. })
    ));

    // Hold 30 -> Release -> all 140 available again
    let h_rel = block_on(LoyaltyService::authorize_hold(
        &store, &sink, &sf_self,
        AuthorizeLoyaltyHoldInput {
            program_id: None, customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
            holder_type: "CART".to_string(), holder_id: "c_rel".to_string(), points_requested: 30,
            order_payable_minor: 20_000, idempotency_key: "h-rel".to_string(), ttl_ms_override: None,
        },
        now + 110_000,
    )).expect("hold rel");
    let released = block_on(LoyaltyService::release_hold(&store, &sink, &sf_self, &h_rel.id, now + 115_000))
        .expect("release");
    assert_eq!(released.status, LoyaltyHoldStatus::Released);

    // Hold 60 pts & test OCC race abort on capture before real capture
    let h_fifo = block_on(LoyaltyService::authorize_hold(
        &store, &sink, &sf_self,
        AuthorizeLoyaltyHoldInput {
            program_id: None, customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
            holder_type: "CART".to_string(), holder_id: "c_fifo".to_string(), points_requested: 60,
            order_payable_minor: 20_000, idempotency_key: "h-fifo".to_string(), ttl_ms_override: None,
        },
        now + 120_000,
    )).expect("hold 60");
    assert_eq!(h_fifo.value_minor, 3_000);

    store.arm_race_once(SqlStmt::new(
        "UPDATE loyalty_accounts SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&ord_res.account.id).into()],
    ));
    assert!(matches!(
        block_on(LoyaltyService::capture_hold(&store, &sink, &owner, &h_fifo.id, now + 125_000)),
        Err(EngineError::Conflict { .. })
    ));

    let captured = block_on(LoyaltyService::capture_hold(&store, &sink, &owner, &h_fifo.id, now + 126_000))
        .expect("capture 60");
    assert_eq!(captured.status, LoyaltyHoldStatus::Captured);

    // FIFO verified: Lot 1 (40) -> 0 remaining; Lot 2 (100) -> 80 remaining!
    let lots = block_on(LoyaltyRepository::list_fifo_unexpired_lots(
        &store, &shop, &ord_res.account.id, now + 126_000,
    )).expect("lots");
    assert_eq!(lots.len(), 1);
    assert_eq!(lots.first().expect("remaining lot").points_remaining, 80);
    assert!(sink.events.borrow().iter().any(|e| matches!(e, DomainEvent::LoyaltyPointsRedeemed { points: 60, .. })));

    // Rewards: Pre-tax CouponDiscount + limited-stock StoreCreditConvert (gold tier locked vs silver unlocked)
    let rw_gold = block_on(LoyaltyService::save_reward(
        &store, &sink, &owner,
        SaveLoyaltyRewardInput {
            program_id: prog.id.clone(), reward_kind: LoyaltyRewardKind::CouponDiscount,
            title: "Gold 10% Off".to_string(), points_cost: 20, reward_value_minor: 0,
            discount_bps: 1_000, discount_cap_minor: Some(500), min_tier_rank: 2,
            stock_remaining: None, is_active: true,
        },
        now + 130_000,
    )).expect("rw gold");
    assert!(matches!(
        block_on(LoyaltyService::redeem_reward(
            &store, &sink, &sf_self,
            RedeemLoyaltyRewardInput {
                reward_id: rw_gold.id, customer_id: cust.id.clone(),
                holder_type: "CART".to_string(), holder_id: "c_gold".to_string(),
                order_payable_minor: Some(8_000), idempotency_key: "rw-gold-1".to_string(),
            },
            now + 135_000,
        )),
        Err(EngineError::Validation { code: "TIER_TOO_LOW_FOR_REWARD", .. })
    ));

    let rw_coupon = block_on(LoyaltyService::save_reward(
        &store, &sink, &owner,
        SaveLoyaltyRewardInput {
            program_id: prog.id.clone(), reward_kind: LoyaltyRewardKind::CouponDiscount,
            title: "Silver 10% Voucher".to_string(), points_cost: 15, reward_value_minor: 0,
            discount_bps: 1_000, discount_cap_minor: Some(600), min_tier_rank: 1,
            stock_remaining: None, is_active: true,
        },
        now + 136_000,
    )).expect("rw coupon");
    let out_coupon = block_on(LoyaltyService::redeem_reward(
        &store, &sink, &sf_self,
        RedeemLoyaltyRewardInput {
            reward_id: rw_coupon.id, customer_id: cust.id.clone(),
            holder_type: "CART".to_string(), holder_id: "c_coup".to_string(),
            order_payable_minor: Some(5_000), idempotency_key: "rw-coup-1".to_string(),
        },
        now + 137_000,
    )).expect("redeem coupon");
    assert!(out_coupon.is_pretax_tax_reducing);
    assert_eq!(out_coupon.benefit_value_minor, 500);
    assert_eq!(out_coupon.account.available_points, 65);

    // StoreCreditConvert (stock = 1): converts 20 pts -> Rs 10 (1_000 minor) store credit atomically!
    let rw_sc = block_on(LoyaltyService::save_reward(
        &store, &sink, &owner,
        SaveLoyaltyRewardInput {
            program_id: prog.id.clone(), reward_kind: LoyaltyRewardKind::StoreCreditConvert,
            title: "Convert 20 Stars -> Wallet".to_string(), points_cost: 20, reward_value_minor: 1_000,
            discount_bps: 0, discount_cap_minor: None, min_tier_rank: 1,
            stock_remaining: Some(1), is_active: true,
        },
        now + 140_000,
    )).expect("rw sc");
    let out_sc = block_on(LoyaltyService::redeem_reward(
        &store, &sink, &sf_self,
        RedeemLoyaltyRewardInput {
            reward_id: rw_sc.id.clone(), customer_id: cust.id.clone(),
            holder_type: "WALLET".to_string(), holder_id: "w1".to_string(),
            order_payable_minor: None, idempotency_key: "rw-sc-1".to_string(),
        },
        now + 145_000,
    )).expect("redeem store credit");
    assert_eq!(out_sc.store_credit_credited_minor, 1_000);
    assert_eq!(out_sc.account.available_points, 45);
    assert!(!out_sc.is_pretax_tax_reducing);

    let sc_acct = block_on(CustomerService::get_store_credit_account(
        &store, &owner, &cust.id, CurrencyCode::INR,
    ))
    .expect("sc acct")
    .expect("sc exists");
    assert_eq!(sc_acct.balance_minor, 1_000);
    let cust_synced = block_on(CustomerService::retrieve_customer(&store, &owner, &pii_keys, &cust.id))
        .expect("synced customer");
    assert_eq!(cust_synced.loyalty_points, 45);

    // 2nd redemption hits stock=0 exhaustion; same-idem replay still idempotent!
    assert!(matches!(
        block_on(LoyaltyService::redeem_reward(
            &store, &sink, &sf_self,
            RedeemLoyaltyRewardInput {
                reward_id: rw_sc.id.clone(), customer_id: cust.id.clone(),
                holder_type: "WALLET".to_string(), holder_id: "w2".to_string(),
                order_payable_minor: None, idempotency_key: "rw-sc-2".to_string(),
            },
            now + 146_000,
        )),
        Err(EngineError::Validation { code: "REWARD_OUT_OF_STOCK", .. })
    ));
    let replay_sc = block_on(LoyaltyService::redeem_reward(
        &store, &sink, &sf_self,
        RedeemLoyaltyRewardInput {
            reward_id: rw_sc.id, customer_id: cust.id.clone(),
            holder_type: "WALLET".to_string(), holder_id: "w1".to_string(),
            order_payable_minor: None, idempotency_key: "rw-sc-1".to_string(),
        },
        now + 147_000,
    )).expect("idem replay sc");
    assert_eq!(replay_sc.account.available_points, 45);
}
