//! Full 6-Crate Cross-Module Real-SQLite E2E Test (`<= 360` lines):
//! `customer` + `tax` (SPV vs MPV + India GST) + `cart` (Mixed-Tender Credits) +
//! `gift_card` (CSPRNG, Hold -> Capture -> Refund) + `loyalty` (Hold -> Capture -> Earn/Tier -> Clawback) +
//! `order` (Placement -> Partial Return/QC -> Mixed-Tender Refund).
#![allow(clippy::expect_used)]

use crate::inputs::{
    PlaceOrderFromCartInput, ProcessReturnRefundInput, QcItemOutcomeInput, ReceiveReturnQcInput,
    RequestReturnInput, ReturnItemQtyInput, SyncShipmentRtoInput,
};
use crate::models::OrderPaymentMode;
use crate::models_ops::{ReturnRefundMethod, ReturnStatus};
use crate::service::OrderModuleService;
use crate::test_fixtures::{build_ready_customer_cart, sample_cart_line};
use crate::test_sqlite::{owner_ctx, setup_full_db, storefront_ctx};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::HashMap;
use storeos_cart::inputs::ApplyCreditLineInput;
use storeos_cart::models::CreditLineKind;
use storeos_cart::CartModuleService;
use storeos_customer::inputs::CreateCustomerInput;
use storeos_customer::pii_crypto::CustomerPiiKeys;
use storeos_customer::CustomerService;
use storeos_gift_card::inputs::{
    CaptureGiftCardHoldInput, GiftCardCryptoConfig, IssueGiftCardInput, PlaceGiftCardHoldInput,
    RefundToGiftCardInput,
};
use storeos_gift_card::models::{GiftCardHoldStatus, GiftCardStatus, GiftCardVoucherKind};
use storeos_gift_card::GiftCardService;
use storeos_kernel::security::auth_tokens::PasswordKdfProfile;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, OrderId, SecretString};
use storeos_loyalty::inputs::{
    AdjustLoyaltyPointsInput, AuthorizeLoyaltyHoldInput, AwardOrderLoyaltyPointsInput,
    ProcessLoyaltyClawbackInput, SaveLoyaltyProgramInput, SaveLoyaltyTierInput,
};
use storeos_loyalty::models::{ClawbackPolicy, LoyaltyEarnTrigger, LoyaltyHoldStatus};
use storeos_loyalty::LoyaltyService;
use storeos_tax::models_gst::GstMode;
use storeos_tax::models_gst_inputs::GstInvoiceLineInput;

#[allow(clippy::too_many_arguments)]
fn card_issue_input(
    cust_id: CustomerId,
    amt: i64,
    kind: GiftCardVoucherKind,
    hsn: Option<&str>,
    gst_ppm: i64,
    prefix: &str,
) -> IssueGiftCardInput {
    IssueGiftCardInput {
        design_id: None, currency_code: CurrencyCode::INR, initial_amount_minor: amt, quantity: 1,
        voucher_kind: kind, spv_hsn_sac: hsn.map(str::to_string), spv_gst_rate_ppm: gst_ppm,
        spv_cess_ppm: 0, custom_code: None, pin: None, pending_payment_activation: false,
        deliver_at_ms: None, assigned_customer_id: Some(cust_id), assigned_email: None,
        recipient_name: None, recipient_contact: None, personal_message: None,
        purchased_order_id: None, purchased_order_item_id: None, purchased_cart_id: None,
        expires_at_ms: None, code_prefix_override: Some(prefix.to_string()), metadata: Map::new(),
    }
}

#[test]
fn tdd_cross_module_e2e_customer_tax_cart_gift_card_loyalty_and_order_partial_return() {
    let (store, sink, shop) = setup_full_db();
    let owner = owner_ctx(shop.clone());
    let now = 1_765_000_000_000_i64;
    block_on(CustomerService::apply_migrations(&store, now)).expect("cust mig");
    block_on(GiftCardService::apply_migrations(&store, now)).expect("gc mig");
    block_on(LoyaltyService::apply_migrations(&store, now)).expect("loy mig");

    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("e2e_dek_key_32_bytes_secret_000001".to_string()),
        SecretString::new("e2e_hmac_key_32_bytes_secret_00001".to_string()),
    ).expect("pii keys");
    let cust = block_on(CustomerService::create_customer(
        &store, &sink, &owner, &pii_keys,
        CreateCustomerInput {
            email: Some("kavya.e2e@storeos.in".to_string()),
            phone: Some("+919820054321".to_string()),
            first_name: Some("Kavya".to_string()),
            last_name: Some("Mehta".to_string()),
            email_verified: true,
            phone_verified: true,
            ..Default::default()
        },
        now,
    )).expect("cust");
    let sf_ctx = storefront_ctx(shop.clone(), Some(cust.id.clone()));

    let gc_cfg = GiftCardCryptoConfig {
        hmac_pepper: SecretString::new("e2e_gc_hmac_pepper_32_bytes_000001".to_string()),
        master_seal_key: SecretString::new("e2e_gc_seal_key_32_bytes_000000001".to_string()),
        kdf_profile: PasswordKdfProfile::Argon2idEdge,
    };

    // 1. Issue MPV (15_000, 0 GST) + SPV (10_000, HSN 6109 @ 18% GST) & verify tax-inclusive SPV offset
    let mpv = block_on(GiftCardService::issue_gift_cards(
        &store, &sink, &owner, &gc_cfg,
        card_issue_input(cust.id.clone(), 15_000, GiftCardVoucherKind::Mpv, None, 0, "KAV"),
        now + 5,
    )).expect("mpv").pop().expect("mpv");
    let spv = block_on(GiftCardService::issue_gift_cards(
        &store, &sink, &owner, &gc_cfg,
        card_issue_input(cust.id.clone(), 10_000, GiftCardVoucherKind::Spv, Some("6109"), 180_000, "SPV"),
        now + 6,
    )).expect("spv").pop().expect("spv");

    let spv_offset = GiftCardService::compute_spv_gst_offsets_for_mode(
        &spv.card, 10_000,
        &[GstInvoiceLineInput {
            source_line_id: "li-spv".to_string(), sku: "SKU-6109".to_string(),
            title: "Silk Kurta".to_string(), hsn_code: "6109".to_string(), uqc: "NOS".to_string(),
            qty: 1, unit_price_minor: 40_000, discount_minor: 0, gst_rate_ppm: 180_000,
            cess_ppm: 0, is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
        }],
        GstMode::MrpInclusive,
    ).expect("spv offset");
    assert_eq!(spv_offset.total_offset_applied_minor, 10_000);

    // 2. Loyalty Program + Bronze/Silver tiers + seed 40 welcome coins
    let prog = block_on(LoyaltyService::save_program(
        &store, &sink, &owner,
        SaveLoyaltyProgramInput {
            program_id: None, currency_code: CurrencyCode::INR, name: "Kavya Circle".to_string(),
            points_label: "Coins".to_string(), is_active: true, is_default: true,
            earn_points_per_unit: 1, spend_unit_minor: 1_000, min_order_minor: 5_000,
            redemption_value_per_point_minor: 100, min_redeem_points: 10, max_redeem_bps: 5_000,
            exclude_tax: true, exclude_shipping: true, exclude_giftcard_purchase: true,
            exclude_credit_tender: true, point_expiry_days: Some(365), hold_ttl_ms: Some(900_000),
            clawback_policy: ClawbackPolicy::AllowNegativeDebt,
            earn_trigger_prepaid: Some(LoyaltyEarnTrigger::OnPaid),
            earn_trigger_cod: Some(LoyaltyEarnTrigger::OnDelivered),
            tier_eval_window_days: Some(90), allow_tier_downgrade: true,
        },
        now + 10,
    )).expect("prog");
    for (slug, name, rank, spend, mult) in [
        ("bronze", "Bronze", 0, 0, 10_000),
        ("silver", "Silver", 1, 20_000, 15_000),
    ] {
        block_on(LoyaltyService::save_tier(
            &store, &sink, &owner,
            SaveLoyaltyTierInput {
                program_id: prog.id.clone(), slug: slug.to_string(), name: name.to_string(),
                rank_order: rank, min_spend_minor: spend, earn_multiplier_bps: mult,
                extra_perks: Map::new(), badge_color: None,
            },
            now + 11 + rank,
        )).expect("tier");
    }
    block_on(LoyaltyService::adjust_points_manual(
        &store, &sink, &owner,
        AdjustLoyaltyPointsInput {
            program_id: prog.id.clone(), customer_id: cust.id.clone(), points_delta: 40,
            expires_at_ms: None, reason: "Welcome seed".to_string(), idempotency_key: "e2e-seed-40".to_string(),
        },
        now + 15,
    )).expect("seed 40");

    // 3. Cart (2x20_000 = 40_000 items + 3_600 CGST + 5_000 ship = 48_600) + Loyalty + GC holds
    let mut cart = build_ready_customer_cart(
        &store, &sink, &shop, cust.id.clone(), "400001",
        vec![sample_cart_line("Festive Kurta", 2, 20_000, None)],
        5_000, now + 20,
    );
    assert_eq!(cart.totals.total_minor, 48_600);

    let loy_hold = block_on(LoyaltyService::authorize_hold(
        &store, &sink, &sf_ctx,
        AuthorizeLoyaltyHoldInput {
            program_id: Some(prog.id.clone()), customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
            holder_type: "CART".to_string(), holder_id: cart.cart.id.to_string(), points_requested: 20,
            order_payable_minor: cart.totals.total_minor, idempotency_key: "e2e-loy-hold".to_string(), ttl_ms_override: None,
        },
        now + 25,
    )).expect("loy hold");
    let gc_hold = block_on(GiftCardService::place_hold(
        &store, &sink, &sf_ctx, &gc_cfg,
        PlaceGiftCardHoldInput {
            code: mpv.plain_code, pin: None, cart_id: cart.cart.id.clone(), currency_code: CurrencyCode::INR,
            amount_minor: 15_000, existing_cart_card_count: 0, idempotency_key: "e2e-gc-hold".to_string(),
            ttl_ms_override: None,
        },
        now + 26,
    )).expect("gc hold");

    cart = block_on(CartModuleService::apply_credit_line(
        &store, &sink, &sf_ctx, &cart.cart.id,
        ApplyCreditLineInput {
            expected_cart_version: cart.cart.version, kind: CreditLineKind::LoyaltyPoints,
            reference: Some("LOYALTY_HOLD".to_string()), reference_id: Some(loy_hold.id.to_string()),
            code_or_label: "20 Coins".to_string(), amount_minor: 2_000, metadata: Map::new(),
        },
        None, now + 27,
    )).expect("apply loyalty credit");
    cart = block_on(CartModuleService::apply_credit_line(
        &store, &sink, &sf_ctx, &cart.cart.id,
        ApplyCreditLineInput {
            expected_cart_version: cart.cart.version, kind: CreditLineKind::GiftCard,
            reference: Some("GIFT_CARD_HOLD".to_string()), reference_id: Some(gc_hold.id.to_string()),
            code_or_label: mpv.card.last4.clone(), amount_minor: 15_000, metadata: Map::new(),
        },
        None, now + 28,
    )).expect("apply gc credit");
    assert_eq!(cart.totals.total_minor, 31_600);
    assert_eq!(cart.totals.credit_line_total_minor, 17_000);

    // 4. Place mixed-tender order & capture both GiftCard + Loyalty holds + award eligible spend points
    let grp = block_on(OrderModuleService::place_order_from_cart_occ(
        &store, &sink, &sf_ctx,
        PlaceOrderFromCartInput {
            cart_id: cart.cart.id.clone(), expected_cart_version: cart.cart.version,
            payment_mode: OrderPaymentMode::Prepaid, payment_covered_minor: Some(31_600),
            option_seller_map: HashMap::new(), guest_lookup_token: Some("e2e_guest_tok_1".to_string()),
            ..Default::default()
        },
        None, now + 30,
    )).expect("place order");
    let ord = grp.orders.first().expect("ord");
    let ord_id: OrderId = ord.order.id.clone();

    let cap_gc = block_on(GiftCardService::capture_hold(
        &store, &sink, &owner,
        CaptureGiftCardHoldInput {
            hold_id: gc_hold.id, order_id: ord_id.clone(),
            capture_amount_minor: Some(15_000), idempotency_key: "e2e-cap-gc".to_string(),
        },
        now + 31,
    )).expect("cap gc");
    assert_eq!(cap_gc.status, GiftCardHoldStatus::Captured);
    let cap_loy = block_on(LoyaltyService::capture_hold(&store, &sink, &owner, &loy_hold.id, now + 32))
        .expect("cap loy");
    assert_eq!(cap_loy.status, LoyaltyHoldStatus::Captured);

    let earn = block_on(LoyaltyService::award_points_for_order(
        &store, &sink, &owner,
        AwardOrderLoyaltyPointsInput {
            program_id: Some(prog.id.clone()), customer_id: cust.id.clone(), order_id: ord_id.clone(),
            currency_code: CurrencyCode::INR, is_cod: false, trigger: LoyaltyEarnTrigger::OnPaid,
            items_gross_minor: 48_600, discount_minor: 0, tax_minor: 3_600, shipping_minor: 5_000,
            giftcard_purchase_minor: 0, credit_tender_paid_minor: 17_000, category_slugs: vec![],
            idempotency_key: "e2e-earn-ord".to_string(),
        },
        now + 35,
    )).expect("earn");
    assert_eq!(earn.eligible_spend_minor, 23_000);
    assert_eq!(earn.net_credited_points, 23);
    assert_eq!(earn.tier_upgraded_to.as_deref(), Some("silver"));
    assert_eq!(earn.account.available_points, 43);

    // 5. Deliver -> Partial Return (1 of 2 Kurtas) -> QC Pass -> Refund to GiftCard + Loyalty clawback -> Silver->Bronze!
    block_on(OrderModuleService::sync_shipment_or_rto_status(
        &store, &sink, &owner,
        SyncShipmentRtoInput {
            order_id: ord_id.clone(), expected_version: ord.order.version,
            event_kind: "DELIVERED".to_string(), delivered_at_ms: Some(now + 38), open_box_otp_plain: None,
        },
        now + 38,
    )).expect("delivered");
    let oi = ord.items.first().expect("item");
    let ret = block_on(OrderModuleService::request_return(
        &store, &sink, &sf_ctx,
        RequestReturnInput {
            order_id: ord_id.clone(), location_id: None, refund_method: ReturnRefundMethod::GiftCard,
            return_shipping_minor: None, return_shipping_name: None, unboxing_video_b2_key: None,
            items: vec![ReturnItemQtyInput {
                order_item_id: oi.order_item_id.clone(), quantity: 1, reason_id: None,
                is_remorse_return: false, note: Some("Size mismatch".to_string()),
            }],
            no_notification: false, metadata: Map::new(),
        },
        now + 40,
    )).expect("req ret");
    let ret = block_on(OrderModuleService::receive_return_with_qc(
        &store, &sink, &owner,
        ReceiveReturnQcInput {
            return_id: ret.id.clone(), expected_version: ret.version, qc_passed: true,
            qc_notes: "Intact tag".to_string(),
            items: vec![QcItemOutcomeInput {
                order_item_id: oi.order_item_id.clone(), good_qty: 1, damaged_or_fraud_qty: 0,
                restock_location_id: None, inventory_item_id: None,
            }],
        },
        now + 45,
    )).expect("qc");
    let refunded = block_on(OrderModuleService::process_return_refund(
        &store, &sink, &owner,
        ProcessReturnRefundInput {
            return_id: ret.id.clone(), expected_version: ret.version, requested_refund_minor: Some(10_000),
            refund_method: Some(ReturnRefundMethod::GiftCard), reference_id: Some("e2e-ref-gc".to_string()),
            note: Some("Refund 1 kurta share to Gift Card".to_string()),
        },
        now + 50,
    )).expect("refund");
    assert_eq!(refunded.status, ReturnStatus::Refunded);

    let gc_ref = block_on(GiftCardService::refund_to_gift_card(
        &store, &sink, &owner,
        RefundToGiftCardInput {
            gift_card_id: mpv.card.id, order_id: ord_id.clone(), return_id: Some(ret.id),
            amount_minor: 10_000, reason: "Order partial return refund".to_string(),
            idempotency_key: "e2e-gc-refund".to_string(),
        },
        now + 55,
    )).expect("gc refund");
    assert_eq!(gc_ref.remaining_amount_minor, 10_000);
    assert_eq!(gc_ref.status, GiftCardStatus::PartiallyRedeemed);

    let claw = block_on(LoyaltyService::process_order_clawback(
        &store, &sink, &owner,
        ProcessLoyaltyClawbackInput {
            program_id: Some(prog.id), customer_id: cust.id.clone(), currency_code: CurrencyCode::INR,
            order_id: ord_id, revoke_earned_points: 11, restore_redeemed_points: 10, reverse_spend_minor: 11_500,
            reason: "Partial return adjustment".to_string(), idempotency_key: "e2e-loy-claw".to_string(),
        },
        now + 60,
    )).expect("loy claw");
    assert_eq!(claw.account.available_points, 42);
    assert_eq!(claw.tier_downgraded_to.as_deref(), Some("bronze"));
    let cust_final = block_on(CustomerService::retrieve_customer(&store, &owner, &pii_keys, &cust.id))
        .expect("final customer");
    assert_eq!(cust_final.loyalty_points, 42);
    assert_eq!(cust_final.loyalty_tier.as_deref(), Some("bronze"));

    let other_sf = storefront_ctx(shop, Some(CustomerId::new()));
    assert!(matches!(
        block_on(LoyaltyService::get_loyalty_summary(&store, &other_sf, None, &cust.id, CurrencyCode::INR, now + 65)),
        Err(EngineError::Forbidden { .. })
    ));
}
