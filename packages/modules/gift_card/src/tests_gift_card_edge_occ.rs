//! Checkpoint-1 security, atomic OCC rollback, IDOR, chunked D1 activation/void,
//! PIN policy, sweep-starvation & B2B Exclusive SPV regression tests (`storeos-gift-card`).
#![allow(clippy::expect_used)]

use crate::inputs::{
    CaptureGiftCardHoldInput, ClaimGiftCardToWalletInput, CreateGiftCardBatchInput,
    PlaceGiftCardHoldInput, RefundToGiftCardInput, ReleaseGiftCardHoldInput, TopUpGiftCardInput,
    UpdateGiftCardPolicyInput, VerifyGiftCardInput,
};
use crate::models::{GiftCardHoldStatus, GiftCardStatus, GiftCardVoucherKind};
use crate::service::GiftCardService;
use crate::test_sqlite::{
    default_issue_input, owner_ctx, storefront_ctx, test_crypto_cfg, RecordingEventSink,
    SqliteTestStore,
};
use futures::executor::block_on;
use serde_json::Map;
use storeos_customer::inputs::{AdjustStoreCreditInput, CreateCustomerInput};
use storeos_customer::models::StoreCreditTxKind;
use storeos_customer::pii_crypto::CustomerPiiKeys;
use storeos_customer::CustomerService;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    Actor, CartId, CurrencyCode, CustomerId, EngineError, OrderId, RoleId, SecretString, ShopId,
    SubscriptionState, UserId,
};
use storeos_tax::models_gst::GstMode;
use storeos_tax::models_gst_inputs::GstInvoiceLineInput;

#[test]
fn tdd_occ_abort_guards_idor_pin_lockout_55card_chunks_and_b2b_spv() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let cfg = test_crypto_cfg();
    let now = 1_760_500_000_000_i64;
    block_on(GiftCardService::apply_migrations(&store, now)).expect("gc mig");
    block_on(CustomerService::apply_migrations(&store, now)).expect("cust mig");

    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("cust_dek_key_32_bytes_secret_00003".to_string()),
        SecretString::new("cust_hmac_key_32_bytes_secret_0003".to_string()),
    )
    .expect("pii keys");
    let cust = block_on(CustomerService::create_customer(
        &store,
        &sink,
        &owner,
        &pii_keys,
        CreateCustomerInput {
            email: Some("meera@example.in".to_string()),
            phone: Some("+919820099887".to_string()),
            first_name: Some("Meera".to_string()),
            last_name: Some("Nair".to_string()),
            email_verified: true,
            phone_verified: true,
            ..Default::default()
        },
        now,
    ))
    .expect("cust");
    let guest_sf = storefront_ctx(shop.clone(), None);
    let cust_sf = storefront_ctx(shop.clone(), Some(cust.id.clone()));
    let other_sf = storefront_ctx(shop.clone(), Some(CustomerId::new()));

    // 1. Batch RBAC requires gift_card_batch:create & random-PIN returns usable plain_pin
    let card_only_staff = storeos_kernel::types::RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["gift_card:create".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("staff ctx");
    let batch_err = block_on(GiftCardService::create_batch(
        &store,
        &sink,
        &card_only_staff,
        &cfg,
        CreateGiftCardBatchInput {
            batch_code: "NO-BATCH-PERM".to_string(),
            title: "Blocked".to_string(),
            design_id: None,
            currency_code: CurrencyCode::INR,
            amount_per_card_minor: 10_000,
            quantity: 2,
            voucher_kind: GiftCardVoucherKind::Mpv,
            spv_hsn_sac: None,
            spv_gst_rate_ppm: 0,
            spv_cess_ppm: 0,
            pin_for_all: None,
            generate_random_pin_per_card: true,
            expires_at_ms: None,
            initial_inactive: false,
            metadata: Map::new(),
        },
        now + 5,
    ))
    .expect_err("gift_card:create alone cannot create batches");
    assert!(matches!(batch_err, EngineError::Forbidden { .. }));

    let rnd_batch = block_on(GiftCardService::create_batch(
        &store,
        &sink,
        &owner,
        &cfg,
        CreateGiftCardBatchInput {
            batch_code: "RND-PIN-2".to_string(),
            title: "Random PIN Batch".to_string(),
            design_id: None,
            currency_code: CurrencyCode::INR,
            amount_per_card_minor: 25_000,
            quantity: 2,
            voucher_kind: GiftCardVoucherKind::Mpv,
            spv_hsn_sac: None,
            spv_gst_rate_ppm: 0,
            spv_cess_ppm: 0,
            pin_for_all: None,
            generate_random_pin_per_card: true,
            expires_at_ms: None,
            initial_inactive: false,
            metadata: Map::new(),
        },
        now + 10,
    ))
    .expect("random pin batch");
    let first_rnd = rnd_batch.cards.first().expect("rnd card");
    let plain_pin = first_rnd.plain_pin.as_ref().expect("random plain_pin must be revealed");
    let q = block_on(GiftCardService::verify_and_quote(
        &store,
        &guest_sf,
        &cfg,
        VerifyGiftCardInput {
            code: first_rnd.plain_code.clone(),
            pin: Some(plain_pin.clone()),
            currency_code: Some(CurrencyCode::INR),
        },
        now + 15,
    ))
    .expect("redeem random-pin batch card with revealed pin");
    assert_eq!(q.available_amount_minor, 25_000);

    // 2. PINless card blocked on storefront when require_pin_for_storefront_redeem = true
    let pinless = block_on(GiftCardService::issue_gift_cards(
        &store, &sink, &owner, &cfg, default_issue_input(30_000), now + 20,
    ))
    .expect("pinless")
    .pop()
    .expect("p");
    block_on(GiftCardService::update_policy(
        &store,
        &sink,
        &owner,
        UpdateGiftCardPolicyInput {
            require_pin_for_storefront_redeem: Some(true),
            max_failed_pin_attempts: Some(2),
            base_lockout_ms: Some(30_000),
            ..Default::default()
        },
        now + 25,
    ))
    .expect("require pin policy");
    assert!(block_on(GiftCardService::verify_and_quote(
        &store,
        &cust_sf,
        &cfg,
        VerifyGiftCardInput { code: pinless.plain_code.clone(), pin: None, currency_code: None },
        now + 30,
    ))
    .is_err());

    // Disable global pin requirement for bearer tests below
    block_on(GiftCardService::update_policy(
        &store, &sink, &owner,
        UpdateGiftCardPolicyInput { require_pin_for_storefront_redeem: Some(false), ..Default::default() },
        now + 31,
    )).expect("unset pin policy");

    // 3. Wallet manifest & release_hold IDOR blocked; code-authenticated alternatives succeed
    assert!(matches!(
        block_on(GiftCardService::get_wallet_pass_manifest(&store, &guest_sf, &pinless.card.id, "Acme")),
        Err(EngineError::Forbidden { .. })
    ));
    let manifest_by_code = block_on(GiftCardService::get_wallet_pass_manifest_by_code(
        &store, &guest_sf, &cfg, &pinless.plain_code, None, "Acme", now + 35,
    ))
    .expect("manifest by code");
    assert_eq!(manifest_by_code.apple_pkpass.serial_number, pinless.card.id.to_string());

    let c1 = CartId::new();
    let h1 = block_on(GiftCardService::place_hold(
        &store,
        &sink,
        &guest_sf,
        &cfg,
        PlaceGiftCardHoldInput {
            code: pinless.plain_code.clone(),
            pin: None,
            cart_id: c1.clone(),
            currency_code: CurrencyCode::INR,
            amount_minor: 10_000,
            existing_cart_card_count: 0,
            idempotency_key: "idor-h1".to_string(),
            ttl_ms_override: None,
        },
        now + 40,
    ))
    .expect("h1");
    assert!(matches!(
        block_on(GiftCardService::release_hold(
            &store, &sink, &other_sf,
            ReleaseGiftCardHoldInput {
                hold_id: h1.id.clone(),
                cart_id: Some(c1.clone()),
                code: None,
                pin: None,
                reason: None,
                idempotency_key: "rel-idor".to_string(),
            },
            now + 41,
        )),
        Err(EngineError::Forbidden { .. })
    ));
    let rel_ok = block_on(GiftCardService::release_hold_by_code(
        &store,
        &sink,
        &guest_sf,
        &cfg,
        ReleaseGiftCardHoldInput {
            hold_id: h1.id.clone(),
            cart_id: Some(c1),
            code: Some(pinless.plain_code.clone()),
            pin: None,
            reason: Some("Guest cancel".to_string()),
            idempotency_key: "rel-auth-1".to_string(),
        },
        now + 42,
    ))
    .expect("release hold by code");
    assert_eq!(rel_ok.status, GiftCardHoldStatus::Released);

    // 4. capture_hold fails on Deactivated card; refund_to_gift_card fails on PendingPayment/Deactivated
    let h2 = block_on(GiftCardService::place_hold(
        &store, &sink, &guest_sf, &cfg,
        PlaceGiftCardHoldInput {
            code: pinless.plain_code.clone(),
            pin: None,
            cart_id: CartId::new(),
            currency_code: CurrencyCode::INR,
            amount_minor: 5_000,
            existing_cart_card_count: 0,
            idempotency_key: "deact-h2".to_string(),
            ttl_ms_override: None,
        },
        now + 50,
    ))
    .expect("h2");
    block_on(GiftCardService::deactivate_gift_card(&store, &sink, &owner, &pinless.card.id, "Fraud", now + 51))
        .expect("deact");
    assert!(matches!(
        block_on(GiftCardService::capture_hold(
            &store, &sink, &owner,
            CaptureGiftCardHoldInput {
                hold_id: h2.id,
                order_id: OrderId::new(),
                capture_amount_minor: Some(5_000),
                idempotency_key: "cap-deact".to_string(),
            },
            now + 52,
        )),
        Err(EngineError::Conflict { .. })
    ));
    assert!(matches!(
        block_on(GiftCardService::refund_to_gift_card(
            &store, &sink, &owner,
            RefundToGiftCardInput {
                gift_card_id: pinless.card.id.clone(),
                order_id: OrderId::new(),
                return_id: None,
                amount_minor: 1_000,
                reason: "Blocked".to_string(),
                idempotency_key: "ref-deact".to_string(),
            },
            now + 53,
        )),
        Err(EngineError::Validation { code: "GIFT_CARD_NOT_REFUNDABLE_STATUS", .. })
    ));

    // 5. OCC race on top_up_gift_card & claim_gift_card_to_store_credit leaves zero poisoned idem & zero free credit
    let c_occ = block_on(GiftCardService::issue_gift_cards(
        &store, &sink, &owner, &cfg, default_issue_input(40_000), now + 60,
    ))
    .expect("c_occ")
    .pop()
    .expect("c_occ");
    store.arm_race_once(SqlStmt::new(
        "UPDATE gift_cards SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&c_occ.card.id).into()],
    ));
    let top_race = block_on(GiftCardService::top_up_gift_card(
        &store, &sink, &owner,
        TopUpGiftCardInput {
            gift_card_id: c_occ.card.id.clone(),
            amount_minor: 10_000,
            reason: "TopUp race".to_string(),
            idempotency_key: "top-idem-safe".to_string(),
        },
        now + 61,
    ))
    .expect_err("topup OCC race");
    assert!(matches!(top_race, EngineError::Conflict { .. }));
    let top_retry = block_on(GiftCardService::top_up_gift_card(
        &store, &sink, &owner,
        TopUpGiftCardInput {
            gift_card_id: c_occ.card.id.clone(),
            amount_minor: 10_000,
            reason: "TopUp retry".to_string(),
            idempotency_key: "top-idem-safe".to_string(),
        },
        now + 62,
    ))
    .expect("retry with same idem key must NOT be poisoned");
    assert_eq!(top_retry.remaining_amount_minor, 50_000);

    // Seed StoreCredit account then simulate StoreCredit version conflict during GC claim -> must rollback BOTH!
    let sc_init = block_on(CustomerService::adjust_store_credit(
        &store, &sink, &owner,
        AdjustStoreCreditInput {
            customer_id: cust.id.clone(),
            currency_code: CurrencyCode::INR,
            tx_kind: StoreCreditTxKind::Allocate,
            amount_minor: 5_000,
            reference_id: None,
            reason: "Init".to_string(),
            expires_at_ms: None,
        },
        now + 70,
    ))
    .expect("init sc");
    store.arm_race_once(SqlStmt::new(
        "UPDATE store_credit_accounts SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&sc_init.id).into()],
    ));
    let claim_race = block_on(GiftCardService::claim_gift_card_to_store_credit(
        &store, &sink, &cust_sf, &cfg,
        ClaimGiftCardToWalletInput {
            code: c_occ.plain_code.clone(),
            pin: None,
            customer_id: cust.id.clone(),
            currency_code: CurrencyCode::INR,
            claim_email: None,
        },
        now + 71,
    ))
    .expect_err("claim StoreCredit OCC race must abort");
    assert!(matches!(claim_race, EngineError::Conflict { .. }));
    let sc_after = block_on(CustomerService::get_store_credit_account(&store, &owner, &cust.id, CurrencyCode::INR))
        .expect("sc")
        .expect("sc");
    assert_eq!(sc_after.balance_minor, 5_000);
    let q_after = block_on(GiftCardService::verify_and_quote(
        &store, &cust_sf, &cfg,
        VerifyGiftCardInput { code: c_occ.plain_code, pin: None, currency_code: None },
        now + 72,
    ))
    .expect("gc intact after aborted claim");
    assert_eq!(q_after.available_amount_minor, 50_000);

    // 6. 55-card order activation & voiding succeed cleanly inside D1 batch limits (< 100 stmts)
    let big_ord = OrderId::new();
    let mut big_in = default_issue_input(1_000);
    big_in.quantity = 55;
    big_in.pending_payment_activation = true;
    big_in.purchased_order_id = Some(big_ord.clone());
    let big_issued = block_on(GiftCardService::issue_gift_cards(&store, &sink, &owner, &cfg, big_in, now + 80))
        .expect("issue 55 cards");
    assert_eq!(big_issued.len(), 55);
    let activated = block_on(GiftCardService::activate_purchased_gift_cards_for_order(&store, &sink, &owner, &big_ord, now + 81))
        .expect("activate 55 cards");
    assert!(activated.iter().all(|c| c.status == GiftCardStatus::Active));
    let voided = block_on(GiftCardService::void_purchased_gift_cards_for_order(&store, &sink, &owner, &big_ord, "Bulk cancel", now + 82))
        .expect("void 55 cards");
    assert!(voided.iter().all(|c| c.status == GiftCardStatus::Voided));

    // 7. ExclusiveB2B SPV offset computes inclusive room & skips exempt/rate-mismatched lines
    let mut spv_in = default_issue_input(118_000);
    spv_in.voucher_kind = GiftCardVoucherKind::Spv;
    spv_in.spv_hsn_sac = Some("8528".to_string());
    spv_in.spv_gst_rate_ppm = 180_000;
    let spv_card = block_on(GiftCardService::issue_gift_cards(&store, &sink, &owner, &cfg, spv_in, now + 90))
        .expect("spv")
        .pop()
        .expect("spv");
    let b2b_off = GiftCardService::compute_spv_gst_offsets_for_mode(
        &spv_card.card,
        118_000,
        &[
            GstInvoiceLineInput {
                source_line_id: "exempt_item".to_string(),
                sku: "EX".to_string(),
                title: "Exempt".to_string(),
                hsn_code: "852852".to_string(),
                uqc: "NOS".to_string(),
                qty: 1,
                unit_price_minor: 50_000,
                discount_minor: 0,
                gst_rate_ppm: 180_000,
                cess_ppm: 0,
                is_eco_9_5: false,
                is_exempt_or_nil: true,
                spv_pretaxed_offset_minor: 0,
            },
            GstInvoiceLineInput {
                source_line_id: "b2b_tv".to_string(),
                sku: "TV".to_string(),
                title: "TV".to_string(),
                hsn_code: "852852".to_string(),
                uqc: "NOS".to_string(),
                qty: 1,
                unit_price_minor: 100_000,
                discount_minor: 0,
                gst_rate_ppm: 180_000,
                cess_ppm: 0,
                is_eco_9_5: false,
                is_exempt_or_nil: false,
                spv_pretaxed_offset_minor: 0,
            },
        ],
        GstMode::ExclusiveB2B,
    )
    .expect("b2b spv");
    assert_eq!(b2b_off.total_offset_applied_minor, 118_000);
    assert_eq!(b2b_off.unapplied_remainder_minor, 0);
    assert_eq!(b2b_off.line_offsets.first().expect("line").source_line_id, "b2b_tv");
}
