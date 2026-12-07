//! Cross-module End-to-End Integration Suite for `storeos-promotion`:
//! integrates `storeos-product`, `storeos-pricing`, `storeos-customer`, `storeos-sales-channel`,
//! `storeos-tax` (`TaxService` + NIC v1.1 e-Invoice JSON), `storeos-payment`, `StrategyRuleSet`, and `.xlsx`.
#![allow(clippy::expect_used)]

use crate::engine_rules::EvalWorkingLine;
use crate::engine_strategy::evaluate_post_promo_strategy_rules;
use crate::migrations::apply_migrations as apply_promo_migrations;
use crate::models::{
    CalcKind, CostBearer, DocumentKind, PromotionLane, RedemptionStatus,
};
use crate::models_inputs::{PromoExportRow, PromotionEvalContext, PromotionLineInput, PromotionPaymentInput};
use crate::models_requests::{
    ClaimCheckoutPromoItem, ClaimCheckoutRequest, CreatePaymentOfferQuoteRequest,
    UpsertStrategyRuleRequest,
};
use crate::service::PromotionService;
use crate::test_sqlite::{
    owner_ctx, sample_create_promo_req, storefront_ctx, RecordingEventSink, SqliteTestStore,
};
use futures::executor::block_on;
use serde_json::Value;
use std::collections::HashMap;
use storeos_customer::{
    CreateCustomerGroupInput, CreateCustomerInput, CustomerPiiKeys, CustomerService,
};
use storeos_kernel::extensions::{
    CartLineSnapshot, CartSnapshot, CourierRateView, PaymentOptionView, StrategyAction,
    StrategyCondition, StrategyMatchMode, StrategyRuleKind,
};
use storeos_kernel::types::{CartId, CurrencyCode, OrderId, Paise, SecretString, ShopId};
use storeos_payment::{
    verify_gateway_integrity, AmountMismatchTolerance, GatewayReportedAmounts, IntegritySpec,
    PaymentModuleService,
};
use storeos_pricing::{apply_migrations as apply_pricing_migrations, strip_and_reapply_tax_inclusive};
use storeos_product::{apply_migrations as apply_prod_migrations, CreateProductInput, ProductService};
use storeos_sales_channel::{
    apply_migrations as apply_channel_migrations, CreateSalesChannelInput, SalesChannelCrudService,
    SalesChannelKind,
};
use storeos_tax::{
    apply_migrations as apply_tax_migrations, build_nic_einvoice_json_v1_1,
    GenerateGstInvoiceInput, GstInvoiceLineInput, GstMode, GstTreatment, HsnGstRateDiscount,
    PartyAddressSnapshot, SaveTaxConfigInput, TaxService, UpsertGstinProfileInput,
};

#[test]
fn e2e_india_d2c_mrp_inclusive_promo_to_gst_einvoice_and_cod_strategy() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_765_000_000_000_i64;

    block_on(apply_prod_migrations(&store, now)).expect("prod ddl");
    block_on(apply_pricing_migrations(&store, now)).expect("pricing ddl");
    block_on(CustomerService::apply_migrations(&store, now)).expect("cust ddl");
    block_on(apply_channel_migrations(&store, now)).expect("sc ddl");
    block_on(apply_tax_migrations(&store, now)).expect("tax ddl");
    block_on(PaymentModuleService::apply_migrations(&store, now)).expect("pay ddl");
    block_on(apply_promo_migrations(&store, now)).expect("promo ddl");

    let channel = block_on(SalesChannelCrudService::create_sales_channel(
        &store,
        &sink,
        &ctx,
        CreateSalesChannelInput {
            name: "Webshop IN".to_string(),
            description: None,
            channel_kind: SalesChannelKind::Webshop,
            is_disabled: false,
            metadata: Default::default(),
        },
        now,
    ))
    .expect("channel");

    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("0123456789abcdef0123456789abcdef"),
        SecretString::new("fedcba9876543210fedcba9876543210"),
    )
    .expect("keys");
    let vip_cust = block_on(CustomerService::create_customer(
        &store,
        &sink,
        &ctx,
        &pii_keys,
        CreateCustomerInput {
            email: Some("vip@brand.in".to_string()),
            first_name: Some("Asha".to_string()),
            has_account: true,
            ..Default::default()
        },
        now,
    ))
    .expect("vip cust");
    let vip_grp = block_on(CustomerService::create_customer_group(
        &store,
        &sink,
        &ctx,
        CreateCustomerGroupInput {
            name: "VIP Club".to_string(),
            ..Default::default()
        },
        now,
    ))
    .expect("vip grp");

    let tee = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "Cotton Tee".to_string(),
            hs_code: Some("610910".to_string()),
            origin_country: Some("IN".to_string()),
            ..Default::default()
        },
        now,
    ))
    .expect("prod 1");
    let earbuds = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "TWS Buds".to_string(),
            hs_code: Some("851762".to_string()),
            origin_country: Some("IN".to_string()),
            ..Default::default()
        },
        now,
    ))
    .expect("prod 2");

    // 11_200 inc @ 12% -> 10_000 ex-tax; 23_600 inc @ 18% -> 20_000 ex-tax
    let (tee_inc, tee_net) = strip_and_reapply_tax_inclusive(11_200, true, 1_200, Some(1_200)).expect("p1");
    let (buds_inc, buds_net) = strip_and_reapply_tax_inclusive(23_600, true, 1_800, Some(1_800)).expect("p2");
    assert_eq!((tee_inc, tee_net, buds_inc, buds_net), (11_200, 10_000, 23_600, 20_000));

    let mut req_vip = sample_create_promo_req("VIP20", PromotionLane::OrderBasket, CostBearer::Seller, 0, true, CalcKind::Percentage, (0, 2_000));
    req_vip.channel_ids = vec![channel.id.to_string()];
    req_vip.customer_group_ids = vec![vip_grp.id.to_string()];
    let p_vip = block_on(PromotionService::create_promotion_full(&store, &sink, &ctx, req_vip, b"pep", now)).expect("p_vip");

    let req_upi = sample_create_promo_req("UPI50", PromotionLane::PaymentOffer, CostBearer::Platform, 0, false, CalcKind::Fixed, (5_000, 0));
    let p_upi = block_on(PromotionService::create_promotion_full(&store, &sink, &ctx, req_upi, b"pep", now)).expect("p_upi");

    let rule = block_on(PromotionService::upsert_strategy_rule_occ(
        &store,
        &sink,
        &ctx,
        UpsertStrategyRuleRequest {
            id: None,
            expected_version: None,
            name: "COD 20% advance for high RTO".to_string(),
            rule_kind: StrategyRuleKind::PaymentCustomization,
            match_mode: StrategyMatchMode::All,
            conditions: vec![StrategyCondition::SubtotalGtePaise { amount: 20_000 }],
            extended_ast: None,
            action: StrategyAction::RequireAdvanceCodPct { min_pct: 20 },
            priority: 10,
            is_active: true,
        },
        now,
    ))
    .expect("strat");

    let lines = vec![
        PromotionLineInput {
            line_id: "l1".into(), product_id: tee.id.to_string(), variant_id: "v_tee".into(),
            seller_id: None, product_type_id: None, category_ids: vec![], collection_ids: vec![],
            tag_ids: vec![], hsn_code: Some("610910".into()), gst_rate_ppm: 120_000,
            is_discountable: true, is_giftcard: false, is_b2b_negotiated: false,
            has_materialized_catalog_discount: false, catalog_stacks_with_cart: true,
            compare_at_unit_minor: None, unit_price_minor: tee_net,
            tax_inclusive_unit_minor: Some(tee_inc), quantity: 1, weight_grams: 200, volume_cm3: 500,
            free_shipping_ineligible: false,
        },
        PromotionLineInput {
            line_id: "l2".into(), product_id: earbuds.id.to_string(), variant_id: "v_buds".into(),
            seller_id: None, product_type_id: None, category_ids: vec![], collection_ids: vec![],
            tag_ids: vec![], hsn_code: Some("851762".into()), gst_rate_ppm: 180_000,
            is_discountable: true, is_giftcard: false, is_b2b_negotiated: false,
            has_materialized_catalog_discount: false, catalog_stacks_with_cart: true,
            compare_at_unit_minor: None, unit_price_minor: buds_net,
            tax_inclusive_unit_minor: Some(buds_inc), quantity: 1, weight_grams: 150, volume_cm3: 300,
            free_shipping_ineligible: false,
        },
    ];
    let eval_ctx = PromotionEvalContext {
        shop_id: shop.as_str().into(),
        order_or_cart_id: "cart_e2e_promo".into(),
        order_group_id: None,
        document_kind: DocumentKind::Checkout,
        recalculate_shipping_promotions: true,
        sales_channel_id: Some(channel.id.to_string()),
        country_code: Some("IN".into()),
        province_code: Some("27".into()),
        postal_code: Some("400001".into()),
        currency_code: CurrencyCode::INR,
        fx_snapshot: None,
        eval_time_ms: now + 100,
        timezone_offset_secs: 19_800,
        customer_id: Some(vip_cust.id.clone()),
        customer_group_ids: vec![vip_grp.id.to_string()],
        company_id: None,
        is_staff: false,
        completed_orders_count: 1,
        days_since_last_completed_order: None,
        lifetime_paid_spend_minor: 0,
        customer_identity_hmac: None,
        rto_risk_score: 70,
        disable_promotions: false,
        locale: None,
        lines: lines.clone(),
        shipping_methods: Vec::new(),
        payment: Some(PromotionPaymentInput {
            method_kind: "upi".into(),
            upi_app_name: Some("gpay".into()),
            ..Default::default()
        }),
        entered_coupon_codes: vec!["VIP20".into()],
        parked_coupon_codes: Vec::new(),
        visit_path: None,
    };

    let sf = storefront_ctx(shop.clone(), Some(vip_cust.id.clone()));
    let eval = block_on(PromotionService::evaluate_cart_authoritative(
        &store, &sf, &eval_ctx, &HashMap::new(), None, b"pep",
    ))
    .expect("eval");
    // 20% off 11_200 = 2_240 payable (2_000 ex-tax); 20% off 23_600 = 4_720 payable (4_000 ex-tax)!
    assert_eq!(eval.total_merchandise_discount_minor, 6_960);
    assert_eq!(eval.total_payment_discount_minor, 5_000);
    assert_eq!(eval.post_promo_subtotal_minor, 24_000);
    assert_eq!(eval.hsn_gst_discounts.len(), 2);

    // Feed HSN ex-GST discounts directly into real StoreOS TaxService & NIC e-Invoice JSON v1.1!
    let prof = block_on(TaxService::upsert_gstin_profile(
        &store, &sink, &ctx,
        UpsertGstinProfileInput {
            seller_id: None, location_id: None, gstin: "27ABCDE1234F1Z0".into(),
            legal_name: "Brand Pvt Ltd".into(), trade_name: None, address_line_1: "Andheri".into(),
            address_line_2: None, city: "Mumbai".into(), pincode: "400053".into(), lut_number: None,
            lut_valid_from_ms: None, lut_valid_to_ms: None, fiscal_year: "2025-26".into(),
            invoice_prefix: "INV".into(), credit_note_prefix: "CN".into(),
        },
        now,
    ))
    .expect("prof");
    block_on(TaxService::save_tax_config(
        &store, &sink, &ctx,
        SaveTaxConfigInput {
            gst_mode: GstMode::ExclusiveB2B, composition_rate_ppm: 0, default_gstin_profile_id: Some(prof.id.clone()),
            seller_state_code: Some("27".into()), annual_turnover_minor: 6_000_000_000,
            eway_threshold_minor: 5_000_000, einvoice_turnover_threshold_minor: 5_000_000_000,
            require_verified_gstin: false, enable_tcs_tds: false, b2cl_threshold_minor: 10_000_000,
            rounding_mode: Default::default(), cash_rounding_interval_minor: 0,
            shipping_tax_strategy: Default::default(), fixed_shipping_tax_bps: 0,
            shipping_sac_code: "996812".into(), seller_upi_vpa: None,
        },
        now,
    ))
    .expect("cfg");

    let (inv, inv_lines) = block_on(TaxService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof.id, invoice_number_override: None,
            place_of_supply_state_code: "27".into(), buyer_gstin: Some("27AABCU9603R1ZN".into()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: PartyAddressSnapshot {
                legal_name: "Buyer Co".into(), trade_name: None, gstin: Some("27AABCU9603R1ZN".into()),
                state_code: "27".into(), address_line_1: "Pune".into(), address_line_2: None,
                city: "Pune".into(), pincode: "411001".into(), country_code: "IN".into(),
            },
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![
                GstInvoiceLineInput {
                    source_line_id: "l1".into(), sku: "TEE-1".into(), title: "Cotton Tee".into(),
                    hsn_code: "610910".into(), uqc: "NOS".into(), qty: 1,
                    unit_price_minor: tee_net, discount_minor: 0, gst_rate_ppm: 120_000, cess_ppm: 0,
                    is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
                },
                GstInvoiceLineInput {
                    source_line_id: "l2".into(), sku: "BUDS-1".into(), title: "TWS Buds".into(),
                    hsn_code: "851762".into(), uqc: "NOS".into(), qty: 1,
                    unit_price_minor: buds_net, discount_minor: 0, gst_rate_ppm: 180_000, cess_ppm: 0,
                    is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
                },
            ],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 200,
    ))
    .expect("inv");
    let tax_discs: Vec<HsnGstRateDiscount> = eval
        .hsn_gst_discounts
        .iter()
        .map(|h| HsnGstRateDiscount {
            hsn_code: h.hsn_code.clone(),
            gst_rate_ppm: h.gst_rate_ppm,
            discount_minor: h.discount_minor,
        })
        .collect();
    let nic = build_nic_einvoice_json_v1_1(&inv, &inv_lines, &tax_discs).expect("nic");
    assert_eq!(nic.get("Version").and_then(|v| v.as_str()), Some("1.1"));
    let nic_items = nic.get("ItemList").and_then(|v| v.as_array()).expect("items");
    assert_eq!(nic_items.first().and_then(|i| i.get("AssAmt")).and_then(Value::as_f64), Some(80.0));
    assert_eq!(nic_items.get(1).and_then(|i| i.get("AssAmt")).and_then(Value::as_f64), Some(160.0));

    // Verify StrategyRule + PaymentQuote + Gateway Integrity + Checkout Commit + .xlsx!
    let wl: Vec<EvalWorkingLine<'_>> = lines
        .iter()
        .map(|l| EvalWorkingLine {
            input: l,
            base_line_total_minor: l.unit_price_minor,
            running_total_minor: l.unit_price_minor,
            tax_inclusive_total_minor: l.tax_inclusive_unit_minor.unwrap_or(0),
            remaining_buy_qty: 1,
            remaining_target_qty: 1,
        })
        .collect();
    let mut pay_opts = vec![PaymentOptionView { id: "cod".into(), label: "COD".into(), is_cod: true, advance_cod_min_pct: None, fee: Paise(0) }];
    let mut rates: Vec<CourierRateView> = Vec::new();
    let cart_snap = CartSnapshot {
        cart_id: CartId::new(), subtotal: Paise(30_000), pincode: Some("400001".into()),
        lines: vec![CartLineSnapshot { sku: "TEE-1".into(), variant_id: None, qty: 1, unit_price: Paise(10_000) }],
    };
    let _ = evaluate_post_promo_strategy_rules(&ctx, &eval_ctx, eval.post_promo_subtotal_minor, &cart_snap, &wl, &[rule], &mut pay_opts, &mut rates);
    assert_eq!(pay_opts.first().expect("cod").advance_cod_min_pct, Some(20));

    let quote = block_on(PromotionService::create_payment_offer_quote(
        &store, &sink, &sf,
        CreatePaymentOfferQuoteRequest {
            promotion_id: p_upi.promotion.id.clone(), order_or_cart_id: "cart_e2e_promo".into(),
            instrument_fingerprint_raw: "upi:gpay@okaxis".into(), eligible_base_minor: 24_000,
            offer_discount_minor: 5_000, cashback_minor: 0, currency_code: "INR".into(), ttl_ms: 60_000,
        },
        b"pep", now + 250,
    ))
    .expect("quote");
    let locked = block_on(PromotionService::verify_and_lock_payment_offer(
        &store, &sink, &sf, &quote.id, "upi:gpay@okaxis", None, b"pep", now + 260,
    ))
    .expect("lock");
    verify_gateway_integrity(
        &IntegritySpec { expected_amount_minor: 24_000 - locked.locked_discount_minor, expected_currency: CurrencyCode::INR, expected_connector_tx_id: None },
        &GatewayReportedAmounts { actual_amount_minor: 19_000, actual_currency: CurrencyCode::INR, connector_tx_id: None },
        AmountMismatchTolerance::strict(),
    )
    .expect("gateway integrity");

    block_on(PromotionService::claim_promotions_for_checkout(
        &store, &sink, &sf,
        ClaimCheckoutRequest {
            order_or_cart_id: "cart_e2e_promo".into(), order_group_id: None,
            customer_id: Some(vip_cust.id), customer_identity_raw: None, card_alias_hmac: None,
            currency_code: "INR".into(),
            items: vec![
                ClaimCheckoutPromoItem {
                    promotion_id: p_vip.promotion.id.clone(), promotion_code: Some("VIP20".into()),
                    claimed_discount_minor: 6_960, seller_cost_minor: 6_960, platform_cost_minor: 0,
                    fx_rate_ppm: 1_000_000, seller_shares_json: "[]".into(),
                    hsn_gst_shares_json: serde_json::to_string(&eval.hsn_gst_discounts).expect("j"),
                    line_shares_json: serde_json::to_string(&eval.line_deltas).expect("l"),
                    quote_id: None,
                },
                ClaimCheckoutPromoItem {
                    promotion_id: p_upi.promotion.id, promotion_code: Some("UPI50".into()),
                    claimed_discount_minor: 5_000, seller_cost_minor: 0, platform_cost_minor: 5_000,
                    fx_rate_ppm: 1_000_000, seller_shares_json: "[]".into(),
                    hsn_gst_shares_json: "[]".into(), line_shares_json: "[]".into(),
                    quote_id: Some(quote.id),
                },
            ],
        },
        b"pep", now + 300,
    ))
    .expect("claim");
    let committed = block_on(PromotionService::commit_claimed_promotions(
        &store, &sink, &ctx, "cart_e2e_promo", "ord_e2e_1", now + 400,
    ))
    .expect("commit");
    assert_eq!(committed.first().expect("cm").status, RedemptionStatus::Committed);

    let xlsx = PromotionService::export_ledger_xlsx(
        &ctx,
        "D2C Promo",
        &[PromoExportRow {
            promotion_code: "VIP20".into(), promo_type: "STANDARD".into(), status: "ACTIVE".into(),
            usage_limit: Some(100), used_count: 1, gst_mode: "PRE_SUPPLY_SEC_15_3_A".into(),
            total_discount_minor: 6_960, batch_id: None,
        }],
    )
    .expect("xlsx");
    assert!(xlsx.starts_with(b"PK\x03\x04"));
}
