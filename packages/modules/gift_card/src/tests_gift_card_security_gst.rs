//! Real SQLite TDD tests for `storeos-gift-card` Foundation:
//! - Policy, Custom Craft Design templates (XSS URL rejection + color validation)
//! - COD block on digital gift card carts
//! - India GST CGST Sec 12(4) MPV (0 GST) vs SPV (`spv_hsn_sac`) -> `storeos-tax` zero double GST
//! - Unbiased Crockford CSPRNG, `I/L->1, O->0` normalization, ZERO plaintext at rest
//! - Bulk Batch D1-chunked minting (`60` cards), PendingPayment activation,
//!   Scheduled Delivery sealing + auto-wipe on dispatch, Wallet Pass Manifest & DPDP scrub.
#![allow(clippy::expect_used)]

use crate::crypto_codes::{
    calculate_lockout_until_ms, compute_code_hmac, generate_crockford_code, normalize_code_for_hash,
    verify_card_pin,
};
use crate::inputs::{
    CreateGiftCardBatchInput, IssueGiftCardInput, PlaceGiftCardHoldInput,
    UpdateGiftCardPolicyInput, UpsertGiftCardDesignInput,
};
use crate::models::{
    CardThemePreset, GiftCardDeliveryStatus, GiftCardStatus, GiftCardVoucherKind,
};
use crate::service::GiftCardService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, test_crypto_cfg, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::HashSet;
use storeos_kernel::types::{CartId, CurrencyCode, CustomerId, EngineError, OrderId, SecretString, ShopId};
use storeos_tax::models_gst_inputs::GstInvoiceLineInput;

#[test]
fn tdd_gift_card_security_designs_cod_spv_batches_scheduled_wallet_and_dpdp() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let cust = CustomerId::new();
    let sf = storefront_ctx(shop.clone(), Some(cust.clone()));
    let cfg = test_crypto_cfg();
    let now = 1_760_100_000_000_i64;
    block_on(GiftCardService::apply_migrations(&store, now)).expect("migrations");

    // 1. Policy & COD firewall
    let pol = block_on(GiftCardService::get_policy(&store, &owner, now)).expect("default policy");
    assert!(!pol.allow_cod_for_digital_gift_card);
    let cod_err = block_on(GiftCardService::validate_cart_allows_cod(&store, &sf, true, true, now))
        .expect_err("COD must be blocked for digital gift card");
    assert!(matches!(
        cod_err,
        EngineError::Validation {
            code: "COD_BLOCKED_FOR_DIGITAL_GIFT_CARD",
            ..
        }
    ));

    let pol = block_on(GiftCardService::update_policy(
        &store,
        &sink,
        &owner,
        UpdateGiftCardPolicyInput {
            allow_stacking: Some(true),
            max_cards_per_checkout: Some(5),
            ..Default::default()
        },
        now + 10,
    ))
    .expect("update policy");
    assert_eq!(pol.max_cards_per_checkout, 5);

    // 2. Design XSS image URL blocked & Custom Craft design saved cleanly
    let bad_design = block_on(GiftCardService::upsert_design(
        &store,
        &sink,
        &owner,
        UpsertGiftCardDesignInput {
            id: None,
            name: "Bad".to_string(),
            theme_preset: CardThemePreset::FestiveDiwali,
            background_color: "#111827".to_string(),
            text_color: "#FFFFFF".to_string(),
            accent_color: "#F59E0B".to_string(),
            background_image_url: Some("javascript:alert(1)".to_string()),
            logo_url: None,
            default_message: None,
            custom_fonts: Map::new(),
            allow_custom_message: true,
            allow_scheduled_delivery: true,
            is_active: true,
            metadata: Map::new(),
            expected_version: None,
        },
        now + 20,
    ))
    .expect_err("xss url blocked");
    assert!(matches!(bad_design, EngineError::Validation { .. }));

    let design = block_on(GiftCardService::upsert_design(
        &store,
        &sink,
        &owner,
        UpsertGiftCardDesignInput {
            id: None,
            name: "Diwali Gold".to_string(),
            theme_preset: CardThemePreset::FestiveDiwali,
            background_color: "#1E1B4B".to_string(),
            text_color: "#FEF3C7".to_string(),
            accent_color: "#F59E0B".to_string(),
            background_image_url: Some("https://cdn.example.in/diwali.webp".to_string()),
            logo_url: None,
            default_message: Some("Shubh Deepavali!".to_string()),
            custom_fonts: Map::new(),
            allow_custom_message: true,
            allow_scheduled_delivery: true,
            is_active: true,
            metadata: Map::new(),
            expected_version: None,
        },
        now + 30,
    ))
    .expect("save design");

    // 3. Crockford generation + ambiguity normalization (I/L -> 1, O -> 0) & PIN dummy verify + exponential lockout
    let (disp, canon) = generate_crockford_code("DIW", 4, 4).expect("crockford code");
    let noisy = disp.to_ascii_lowercase().replace('-', " ");
    assert_eq!(normalize_code_for_hash(&noisy).expect("norm"), canon);
    assert_eq!(normalize_code_for_hash("gcilo0123456").expect("ambig"), "GC1100123456");
    let lock5 = calculate_lockout_until_ms(5, 5, 60_000, now).expect("lock at 5");
    let lock6 = calculate_lockout_until_ms(6, 5, 60_000, now).expect("lock at 6");
    assert_eq!(lock5 - now, 60_000);
    assert_eq!(lock6 - now, 120_000);

    // 4. Purchase qty=2 with PendingPayment + PIN + Scheduled Delivery + DPDP Contact Seal
    let ord_id = OrderId::new();
    let issued = block_on(GiftCardService::issue_gift_cards(
        &store,
        &sink,
        &owner,
        &cfg,
        IssueGiftCardInput {
            design_id: Some(design.id.clone()),
            currency_code: CurrencyCode::INR,
            initial_amount_minor: 100_000,
            quantity: 2,
            voucher_kind: GiftCardVoucherKind::Mpv,
            spv_hsn_sac: None,
            spv_gst_rate_ppm: 0,
            spv_cess_ppm: 0,
            custom_code: None,
            pin: Some(SecretString::new("4321".to_string())),
            pending_payment_activation: true,
            deliver_at_ms: Some(now + 10_000),
            assigned_customer_id: Some(cust.clone()),
            assigned_email: Some(SecretString::new("asha@example.in".to_string())),
            recipient_name: Some("Asha Verma".to_string()),
            recipient_contact: Some(SecretString::new("+919820012345".to_string())),
            personal_message: None,
            purchased_order_id: Some(ord_id.clone()),
            purchased_order_item_id: None,
            purchased_cart_id: None,
            expires_at_ms: None,
            code_prefix_override: Some("FEST".to_string()),
            metadata: Map::new(),
        },
        now + 40,
    ))
    .expect("issue 2 pending cards");
    assert_eq!(issued.len(), 2);
    let first = issued.first().expect("first");
    let second = issued.get(1).expect("second");
    assert_ne!(
        first.plain_code.expose_secret(),
        second.plain_code.expose_secret()
    );
    assert_eq!(first.card.status, GiftCardStatus::PendingPayment);
    assert_eq!(first.card.delivery_status, GiftCardDeliveryStatus::PendingSchedule);
    assert!(first.card.is_pin_required);
    assert_eq!(first.card.personal_message.as_deref(), Some("Shubh Deepavali!"));

    // Zero plaintext code or PIN in DB
    let raw_hmac = store
        .query_scalar_text("SELECT code_hmac FROM gift_cards WHERE id = ?", first.card.id.as_str())
        .expect("hmac stored");
    let expected_hmac =
        compute_code_hmac(&cfg, &shop, &normalize_code_for_hash(first.plain_code.expose_secret()).expect("canon"))
            .expect("hmac");
    assert_eq!(raw_hmac, expected_hmac);
    assert_ne!(raw_hmac, first.plain_code.expose_secret());
    let raw_pin = store
        .query_scalar_text("SELECT pin_hash_phc FROM gift_cards WHERE id = ?", first.card.id.as_str())
        .expect("pin phc stored");
    assert!(!raw_pin.contains("4321"));
    assert!(
        verify_card_pin(
            cfg.kdf_profile,
            &shop,
            &first.card.id,
            Some(&raw_pin),
            true,
            Some(&SecretString::new("4321".to_string())),
        )
        .expect("pin verify ok")
    );

    // Activate purchased order cards -> ACTIVE, then dispatch scheduled delivery -> WIPES scheduled_code_sealed
    let activated = block_on(GiftCardService::activate_purchased_gift_cards_for_order(
        &store, &sink, &owner, &ord_id, now + 50,
    ))
    .expect("activate");
    assert!(activated.iter().all(|c| c.status == GiftCardStatus::Active));
    let too_early = block_on(GiftCardService::dispatch_due_scheduled_deliveries(
        &store, &sink, &owner, &cfg, now + 100, 10,
    ))
    .expect("dispatch before due");
    assert!(too_early.is_empty());
    let delivered = block_on(GiftCardService::dispatch_due_scheduled_deliveries(
        &store, &sink, &owner, &cfg, now + 10_005, 10,
    ))
    .expect("dispatch at due time");
    assert_eq!(delivered.len(), 2);
    assert_eq!(
        delivered.first().expect("d1").revealed_code.expose_secret(),
        first.plain_code.expose_secret()
    );
    assert_eq!(
        delivered.first().expect("d1").unsealed_contact.as_ref().map(|s| s.expose_secret()),
        Some("+919820012345")
    );
    // Sealed scheduled code wiped cleanly after dispatch
    assert!(store
        .query_scalar_text("SELECT scheduled_code_sealed FROM gift_cards WHERE id = ?", first.card.id.as_str())
        .is_none());

    // 5. Wallet pass manifest hides raw code behind PIN & carries design branding
    let pass = block_on(GiftCardService::get_wallet_pass_manifest(
        &store, &sf, &first.card.id, "Banyan Closet",
    ))
    .expect("wallet manifest");
    assert!(pass.apple_pkpass.pin_required_notice);
    assert!(!pass.apple_pkpass.masked_code.contains(first.plain_code.expose_secret()));
    assert_eq!(pass.apple_pkpass.background_color, "#1E1B4B");

    // 6. SPV GiftCard (`spv_hsn_sac = "8528"`, taxed at issuance) matches 6-digit electronics SKU and prevents double GST
    let mpv_bad = block_on(GiftCardService::issue_gift_cards(
        &store,
        &sink,
        &owner,
        &cfg,
        IssueGiftCardInput {
            design_id: None,
            currency_code: CurrencyCode::INR,
            initial_amount_minor: 50_000,
            quantity: 1,
            voucher_kind: GiftCardVoucherKind::Mpv,
            spv_hsn_sac: Some("8528".to_string()),
            spv_gst_rate_ppm: 180_000,
            spv_cess_ppm: 0,
            custom_code: None,
            pin: None,
            pending_payment_activation: false,
            deliver_at_ms: None,
            assigned_customer_id: None,
            assigned_email: None,
            recipient_name: None,
            recipient_contact: None,
            personal_message: None,
            purchased_order_id: None,
            purchased_order_item_id: None,
            purchased_cart_id: None,
            expires_at_ms: None,
            code_prefix_override: None,
            metadata: Map::new(),
        },
        now + 11_000,
    ))
    .expect_err("MPV cannot have SPV tax");
    assert!(matches!(mpv_bad, EngineError::Validation { code: "MPV_CANNOT_HAVE_SPV_TAX", .. }));

    let spv_card = block_on(GiftCardService::issue_gift_cards(
        &store,
        &sink,
        &owner,
        &cfg,
        IssueGiftCardInput {
            design_id: None,
            currency_code: CurrencyCode::INR,
            initial_amount_minor: 118_000,
            quantity: 1,
            voucher_kind: GiftCardVoucherKind::Spv,
            spv_hsn_sac: Some("8528".to_string()),
            spv_gst_rate_ppm: 180_000,
            spv_cess_ppm: 0,
            custom_code: None,
            pin: None,
            pending_payment_activation: false,
            deliver_at_ms: None,
            assigned_customer_id: None,
            assigned_email: None,
            recipient_name: None,
            recipient_contact: None,
            personal_message: None,
            purchased_order_id: None,
            purchased_order_item_id: None,
            purchased_cart_id: None,
            expires_at_ms: None,
            code_prefix_override: None,
            metadata: Map::new(),
        },
        now + 11_010,
    ))
    .expect("issue SPV card")
    .pop()
    .expect("one");

    let offset = GiftCardService::compute_spv_gst_offsets(
        &spv_card.card,
        118_000,
        &[
            GstInvoiceLineInput {
                source_line_id: "apparel".to_string(),
                sku: "TEE".to_string(),
                title: "Shirt".to_string(),
                hsn_code: "610910".to_string(),
                uqc: "NOS".to_string(),
                qty: 1,
                unit_price_minor: 50_000,
                discount_minor: 0,
                gst_rate_ppm: 120_000,
                cess_ppm: 0,
                is_eco_9_5: false,
                is_exempt_or_nil: false,
                spv_pretaxed_offset_minor: 0,
            },
            GstInvoiceLineInput {
                source_line_id: "tv".to_string(),
                sku: "TV43".to_string(),
                title: "Smart TV".to_string(),
                hsn_code: "852852".to_string(),
                uqc: "NOS".to_string(),
                qty: 1,
                unit_price_minor: 118_000,
                discount_minor: 0,
                gst_rate_ppm: 180_000,
                cess_ppm: 0,
                is_eco_9_5: false,
                is_exempt_or_nil: false,
                spv_pretaxed_offset_minor: 0,
            },
        ],
    )
    .expect("spv offset");
    assert_eq!(offset.total_offset_applied_minor, 118_000);
    assert_eq!(offset.line_offsets.first().expect("tv line").source_line_id, "tv");

    // 7. Batch generation > 25 cards exercises multi-chunk D1 commit + uniqueness + CSPRNG pins
    let batch = block_on(GiftCardService::create_batch(
        &store,
        &sink,
        &owner,
        &cfg,
        CreateGiftCardBatchInput {
            batch_code: "CORP-DIW-2026".to_string(),
            title: "Corporate Batch 60".to_string(),
            design_id: Some(design.id),
            currency_code: CurrencyCode::INR,
            amount_per_card_minor: 50_000,
            quantity: 60,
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
        now + 12_000,
    ))
    .expect("batch 60");
    assert_eq!(batch.batch.issued_qty, 60);
    assert_eq!(batch.cards.len(), 60);
    let uniq_codes: HashSet<&str> = batch
        .cards
        .iter()
        .map(|c| c.plain_code.expose_secret())
        .collect();
    assert_eq!(uniq_codes.len(), 60);

    // 8. DPDP erasure strips customer/recipient PII while keeping paid card balance intact
    let scrubbed = block_on(GiftCardService::scrub_customer_pii_for_dpdp(
        &store, &sink, &owner, &cust, now + 13_000,
    ))
    .expect("dpdp scrub");
    assert_eq!(scrubbed, 2);
    let list = block_on(GiftCardService::list_cards(&store, &owner, 5, 0)).expect("list");
    assert!(list
        .iter()
        .find(|c| c.id == first.card.id)
        .is_none_or(|c| c.assigned_customer_id.is_none() && c.remaining_amount_minor == 100_000));

    // 9. Checkpoint 2 regression: place_hold authenticates card BEFORE idempotency lookup & blocks cross-cart replay
    let sf_guest = storefront_ctx(shop, None);
    let cart_a = CartId::new();
    let cart_b = CartId::new();
    let batch_card = batch.cards.first().expect("batch card");
    let hold_a = block_on(GiftCardService::place_hold(
        &store, &sink, &sf_guest, &cfg,
        PlaceGiftCardHoldInput {
            code: batch_card.plain_code.clone(), pin: batch_card.plain_pin.clone(),
            cart_id: cart_a, currency_code: CurrencyCode::INR, amount_minor: 5_000,
            existing_cart_card_count: 0, idempotency_key: "sec-idem-1".to_string(), ttl_ms_override: None,
        },
        now + 13_100,
    )).expect("hold cart A");
    assert_eq!(hold_a.held_amount_minor, 5_000);
    assert!(block_on(GiftCardService::place_hold(
        &store, &sink, &sf_guest, &cfg,
        PlaceGiftCardHoldInput {
            code: SecretString::new("BAD-CODE-GUESS".to_string()), pin: None,
            cart_id: cart_b.clone(), currency_code: CurrencyCode::INR, amount_minor: 5_000,
            existing_cart_card_count: 0, idempotency_key: "sec-idem-1".to_string(), ttl_ms_override: None,
        },
        now + 13_101,
    )).is_err());
    assert!(matches!(
        block_on(GiftCardService::place_hold(
            &store, &sink, &sf_guest, &cfg,
            PlaceGiftCardHoldInput {
                code: batch_card.plain_code.clone(), pin: batch_card.plain_pin.clone(),
                cart_id: cart_b, currency_code: CurrencyCode::INR, amount_minor: 5_000,
                existing_cart_card_count: 0, idempotency_key: "sec-idem-1".to_string(), ttl_ms_override: None,
            },
            now + 13_102,
        )),
        Err(EngineError::Forbidden { .. })
    ));
}
