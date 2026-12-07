//! Real SQLite TDD tests for `storeos-gift-card` Holds, OCC Races, Lockout,
//! Partial Capture, Expired-Card Refunds, Purchased-Card Voiding, and Wallet Claims.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CaptureGiftCardHoldInput, ClaimGiftCardToWalletInput, PlaceGiftCardHoldInput,
    RefundToGiftCardInput, ReleaseGiftCardHoldInput, TopUpGiftCardInput,
    UpdateGiftCardPolicyInput, VerifyGiftCardInput,
};
use crate::models::{GiftCardHoldStatus, GiftCardStatus, GiftCardTxKind};
use crate::service::GiftCardService;
use crate::test_sqlite::{
    default_issue_input, owner_ctx, storefront_ctx, test_crypto_cfg, RecordingEventSink,
    SqliteTestStore,
};
use futures::executor::block_on;
use storeos_customer::inputs::CreateCustomerInput;
use storeos_customer::pii_crypto::CustomerPiiKeys;
use storeos_customer::CustomerService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{CartId, CurrencyCode, EngineError, OrderId, SecretString, ShopId};

#[test]
fn tdd_holds_lockout_occ_partial_capture_refund_void_and_claim_wallet() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let cfg = test_crypto_cfg();
    let now = 1_760_200_000_000_i64;
    block_on(GiftCardService::apply_migrations(&store, now)).expect("gc mig");
    block_on(CustomerService::apply_migrations(&store, now)).expect("cust mig");

    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("cust_dek_key_32_bytes_secret_00002".to_string()),
        SecretString::new("cust_hmac_key_32_bytes_secret_0001".to_string()),
    )
    .expect("pii keys");
    let cust = block_on(CustomerService::create_customer(
        &store,
        &sink,
        &owner,
        &pii_keys,
        CreateCustomerInput {
            email: Some("ravi@example.in".to_string()),
            phone: Some("+919820011223".to_string()),
            first_name: Some("Ravi".to_string()),
            last_name: Some("Kumar".to_string()),
            email_verified: true,
            phone_verified: true,
            ..Default::default()
        },
        now,
    ))
    .expect("create cust");
    let sf = storefront_ctx(shop.clone(), Some(cust.id.clone()));

    // Policy: max 3 failed PIN attempts -> 60s exponential lockout
    block_on(GiftCardService::update_policy(
        &store,
        &sink,
        &owner,
        UpdateGiftCardPolicyInput {
            max_failed_pin_attempts: Some(3),
            base_lockout_ms: Some(60_000),
            hold_ttl_ms: Some(120_000),
            reactivate_expired_on_refund: Some(true),
            refund_expiry_grace_days: Some(30),
            ..Default::default()
        },
        now + 5,
    ))
    .expect("policy");

    let mut card_in = default_issue_input(100_000);
    card_in.pin = Some(SecretString::new("7788".to_string()));
    card_in.assigned_customer_id = Some(cust.id.clone());
    card_in.assigned_email = Some(SecretString::new("ravi@example.in".to_string()));
    card_in.recipient_name = Some("Ravi Kumar".to_string());
    card_in.expires_at_ms = Some(now + 500_000);
    let issued = block_on(GiftCardService::issue_gift_cards(
        &store,
        &sink,
        &owner,
        &cfg,
        card_in,
        now + 10,
    ))
    .expect("issue card")
    .pop()
    .expect("card");

    // 1. Uniform INVALID_GIFT_CARD_OR_PIN on unknown code AND bad PIN + persistence lockout after 3 attempts
    let miss_err = block_on(GiftCardService::verify_and_quote(
        &store,
        &sf,
        &cfg,
        VerifyGiftCardInput {
            code: SecretString::new("GC-0000-0000-0000-0000".to_string()),
            pin: Some(SecretString::new("7788".to_string())),
            currency_code: Some(CurrencyCode::INR),
        },
        now + 11,
    ))
    .expect_err("unknown code fails");
    assert!(matches!(miss_err, EngineError::Validation { code: "INVALID_GIFT_CARD_OR_PIN", .. }));

    for attempt in 1..=3_i64 {
        let bad = block_on(GiftCardService::verify_and_quote(
            &store,
            &sf,
            &cfg,
            VerifyGiftCardInput {
                code: issued.plain_code.clone(),
                pin: Some(SecretString::new("0000".to_string())),
                currency_code: Some(CurrencyCode::INR),
            },
            now + 11 + attempt,
        ))
        .expect_err("bad pin must fail");
        assert!(matches!(bad, EngineError::Validation { code: "INVALID_GIFT_CARD_OR_PIN", .. }));
    }
    // Now even the RIGHT PIN is locked out until now + 60_014!
    let locked_err = block_on(GiftCardService::verify_and_quote(
        &store,
        &sf,
        &cfg,
        VerifyGiftCardInput {
            code: issued.plain_code.clone(),
            pin: Some(SecretString::new("7788".to_string())),
            currency_code: Some(CurrencyCode::INR),
        },
        now + 2_000,
    ))
    .expect_err("card locked out");
    assert!(matches!(locked_err, EngineError::Validation { code: "INVALID_GIFT_CARD_OR_PIN", .. }));

    // After lockout window expires, right PIN succeeds & resets attempts to 0
    let ok_quote = block_on(GiftCardService::verify_and_quote(
        &store,
        &sf,
        &cfg,
        VerifyGiftCardInput {
            code: issued.plain_code.clone(),
            pin: Some(SecretString::new("7788".to_string())),
            currency_code: Some(CurrencyCode::INR),
        },
        now + 70_000,
    ))
    .expect("unlocked verify succeeds");
    assert_eq!(ok_quote.available_amount_minor, 100_000);

    // 2. Two-phase Hold + Stale Hold Auto-Release + Double-Spend Block
    let cart1 = CartId::new();
    let hold1 = block_on(GiftCardService::place_hold(
        &store,
        &sink,
        &sf,
        &cfg,
        PlaceGiftCardHoldInput {
            code: issued.plain_code.clone(),
            pin: Some(SecretString::new("7788".to_string())),
            cart_id: cart1.clone(),
            currency_code: CurrencyCode::INR,
            amount_minor: 80_000,
            existing_cart_card_count: 0,
            idempotency_key: "hold-1".to_string(),
            ttl_ms_override: Some(5_000),
        },
        now + 71_000,
    ))
    .expect("place hold1 80k");
    assert_eq!(hold1.held_amount_minor, 80_000);

    // Concurrent second cart cannot over-hold beyond remaining 20k while hold1 is active!
    let cart2 = CartId::new();
    let over_hold = block_on(GiftCardService::place_hold(
        &store,
        &sink,
        &sf,
        &cfg,
        PlaceGiftCardHoldInput {
            code: issued.plain_code.clone(),
            pin: Some(SecretString::new("7788".to_string())),
            cart_id: cart2.clone(),
            currency_code: CurrencyCode::INR,
            amount_minor: 50_000,
            existing_cart_card_count: 0,
            idempotency_key: "hold-2".to_string(),
            ttl_ms_override: None,
        },
        now + 72_000,
    ))
    .expect_err("insufficient available while hold1 active");
    assert!(matches!(
        over_hold,
        EngineError::Validation {
            code: "INSUFFICIENT_GIFT_CARD_BALANCE",
            ..
        }
    ));

    // After hold1 expires (> 76_000), placing a new hold on cart2 inline-sweeps expired hold1!
    let hold2 = block_on(GiftCardService::place_hold(
        &store,
        &sink,
        &sf,
        &cfg,
        PlaceGiftCardHoldInput {
            code: issued.plain_code.clone(),
            pin: Some(SecretString::new("7788".to_string())),
            cart_id: cart2,
            currency_code: CurrencyCode::INR,
            amount_minor: 70_000,
            existing_cart_card_count: 0,
            idempotency_key: "hold-2-after-exp".to_string(),
            ttl_ms_override: None,
        },
        now + 80_000,
    ))
    .expect("inline expired hold sweep unblocks cart2");
    assert_eq!(hold2.held_amount_minor, 70_000);

    // Partial Capture (capture 45_000 out of 70_000 held -> releases remaining 25_000 hold, balance=55_000!)
    let ord_id = OrderId::new();
    let cap = block_on(GiftCardService::capture_hold(
        &store,
        &sink,
        &owner,
        CaptureGiftCardHoldInput {
            hold_id: hold2.id.clone(),
            order_id: ord_id.clone(),
            capture_amount_minor: Some(45_000),
            idempotency_key: "cap-1".to_string(),
        },
        now + 81_000,
    ))
    .expect("partial capture");
    assert_eq!(cap.status, GiftCardHoldStatus::Captured);
    assert_eq!(cap.captured_amount_minor, 45_000);
    assert_eq!(cap.released_amount_minor, 25_000);

    // 3. Refund AFTER card expires reactivates Expired card with 30-day grace extension
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "UPDATE gift_cards SET status = 'EXPIRED', expires_at_ms = ? WHERE shop_id = ? AND id = ?",
        vec![(now + 90_000).into(), (&shop).into(), (&issued.card.id).into()],
    )]))
    .expect("simulate expired");

    let after_ref = block_on(GiftCardService::refund_to_gift_card(
        &store,
        &sink,
        &owner,
        RefundToGiftCardInput {
            gift_card_id: issued.card.id.clone(),
            order_id: ord_id,
            return_id: None,
            amount_minor: 20_000,
            reason: "Partial order return".to_string(),
            idempotency_key: "gc-ref-1".to_string(),
        },
        now + 100_000,
    ))
    .expect("refund reactivates expired card");
    assert_eq!(after_ref.remaining_amount_minor, 75_000);
    assert_eq!(after_ref.status, GiftCardStatus::PartiallyRedeemed);
    assert!(after_ref.expires_at_ms.is_some_and(|e| e > now + 100_000));

    // 4. Top-up + Atomic Claim Remaining Balance directly into Customer StoreCredit Wallet
    let topped = block_on(GiftCardService::top_up_gift_card(
        &store,
        &sink,
        &owner,
        TopUpGiftCardInput {
            gift_card_id: issued.card.id.clone(),
            amount_minor: 5_000,
            reason: "Goodwill topup".to_string(),
            idempotency_key: "topup-1".to_string(),
        },
        now + 101_000,
    ))
    .expect("top up");
    assert_eq!(topped.remaining_amount_minor, 80_000);

    let claimed = block_on(GiftCardService::claim_gift_card_to_store_credit(
        &store,
        &sink,
        &sf,
        &cfg,
        ClaimGiftCardToWalletInput {
            code: issued.plain_code.clone(),
            pin: Some(SecretString::new("7788".to_string())),
            customer_id: cust.id.clone(),
            currency_code: CurrencyCode::INR,
            claim_email: Some(SecretString::new("ravi@example.in".to_string())),
        },
        now + 102_000,
    ))
    .expect("claim remaining 80k to customer store credit");
    assert_eq!(claimed.status, GiftCardStatus::Exhausted);
    assert_eq!(claimed.remaining_amount_minor, 0);

    let wallet = block_on(CustomerService::get_store_credit_account(
        &store,
        &owner,
        &cust.id,
        CurrencyCode::INR,
    ))
    .expect("query store credit")
    .expect("store credit created");
    assert_eq!(wallet.balance_minor, 80_000);

    // 5. Release unused hold & Void purchased card (rejects partially used, allows unused)
    let mut b_in = default_issue_input(30_000);
    b_in.purchased_order_id = Some(OrderId::new());
    let card_b = block_on(GiftCardService::issue_gift_cards(
        &store,
        &sink,
        &owner,
        &cfg,
        b_in,
        now + 103_000,
    ))
    .expect("card b")
    .pop()
    .expect("b");

    let hb = block_on(GiftCardService::place_hold(
        &store,
        &sink,
        &sf,
        &cfg,
        PlaceGiftCardHoldInput {
            code: card_b.plain_code.clone(),
            pin: None,
            cart_id: CartId::new(),
            currency_code: CurrencyCode::INR,
            amount_minor: 10_000,
            existing_cart_card_count: 0,
            idempotency_key: "hb-1".to_string(),
            ttl_ms_override: None,
        },
        now + 104_000,
    ))
    .expect("hold b");
    let rel = block_on(GiftCardService::release_hold(
        &store,
        &sink,
        &owner,
        ReleaseGiftCardHoldInput {
            hold_id: hb.id,
            cart_id: None,
            code: None,
            pin: None,
            reason: Some("Buyer changed mind".to_string()),
            idempotency_key: "rel-hb-1".to_string(),
        },
        now + 105_000,
    ))
    .expect("release hold b");
    assert_eq!(rel.status, GiftCardHoldStatus::Released);

    let voided = block_on(GiftCardService::void_purchased_gift_cards_for_order(
        &store,
        &sink,
        &owner,
        card_b.card.purchased_order_id.as_ref().expect("ord b"),
        "Order canceled",
        now + 106_000,
    ))
    .expect("void unspent card b");
    assert_eq!(voided.first().expect("v").status, GiftCardStatus::Voided);

    let txs = block_on(GiftCardService::list_transactions(&store, &owner, &issued.card.id, 50))
        .expect("ledger txs");
    assert!(txs.iter().any(|t| t.tx_kind == GiftCardTxKind::ClaimedToWallet));
    assert!(txs.iter().any(|t| t.tx_kind == GiftCardTxKind::Refunded));
    assert!(txs.iter().any(|t| t.tx_kind == GiftCardTxKind::HoldCaptured));

    // 6. Concurrent OCC hold conflict aborts transaction cleanly with Conflict (zero phantom hold row)
    let card_c = block_on(GiftCardService::issue_gift_cards(
        &store,
        &sink,
        &owner,
        &cfg,
        default_issue_input(20_000),
        now + 107_000,
    ))
    .expect("card c")
    .pop()
    .expect("c");

    store.arm_race_once(SqlStmt::new(
        "UPDATE gift_cards SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&card_c.card.id).into()],
    ));
    let race_err = block_on(GiftCardService::place_hold(
        &store,
        &sink,
        &sf,
        &cfg,
        PlaceGiftCardHoldInput {
            code: card_c.plain_code,
            pin: None,
            cart_id: CartId::new(),
            currency_code: CurrencyCode::INR,
            amount_minor: 15_000,
            existing_cart_card_count: 0,
            idempotency_key: "hold-race-c".to_string(),
            ttl_ms_override: None,
        },
        now + 108_000,
    ))
    .expect_err("OCC race must fail with Conflict");
    assert!(matches!(race_err, EngineError::Conflict { .. }));
    let hold_cnt_row = block_on(store.query_one_opt(
        "SELECT COUNT(1) AS cnt FROM gift_card_holds WHERE shop_id = ? AND gift_card_id = ? AND status = 'ACTIVE'",
        vec![(&shop).into(), (&card_c.card.id).into()],
    ));
    assert_eq!(hold_cnt_row.expect("q").expect("r").get("cnt").and_then(|v| v.as_i64()), Some(0));
}
