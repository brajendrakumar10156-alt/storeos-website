//! Cross-Module E2E Integration Test: `storeos-stock-location` + `storeos-customer` +
//! `storeos-product` + `storeos-pricing` + `storeos-tax` on a shared `RealSqliteStore`.
#![allow(clippy::expect_used)]

use crate::migrations::apply_migrations;
use crate::models::{ReplacementPolicy, TaxRateRuleReference, TaxScope};
use crate::models_gst::{
    AdjustmentKind, GstMode, GstTreatment, GstrSection, NoteKind, PartyAddressSnapshot,
};
use crate::models_gst_inputs::{
    GenerateGstInvoiceInput, GstInvoiceLineInput, IssueCreditOrDebitNoteInput, SaveTaxConfigInput,
    UpsertGstinProfileInput,
};
use crate::models_inputs::{
    CreateTaxRateInput, CreateTaxRateRuleInput, CreateTaxRegionInput, ShippingTaxableInput,
    TaxCalculationContext, TaxableLineInput,
};
use crate::service::TaxService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use storeos_customer::{
    apply_migrations as apply_cust_migrations, validate_gstin_with_category_and_pan,
    CreateCompanyInput, CustomerPiiKeys, CustomerService, GstCategory,
};
use storeos_kernel::types::{OrderId, SecretString, ShopId};
use storeos_pricing::strip_and_reapply_tax_inclusive;
use storeos_product::{apply_migrations as apply_prod_migrations, CreateProductInput, ProductService};
use storeos_stock_location::{
    apply_migrations as apply_loc_migrations, lookup_india_pincode, CreateStockLocationInput,
    LocationKind, StockLocationAddressInput, StockLocationService,
};

#[test]
fn cross_module_stock_customer_product_pricing_to_gst_ca_pack_e2e() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);
    let now = 1_760_000_000_000_i64;

    block_on(apply_loc_migrations(&store, now)).expect("loc ddl");
    block_on(apply_cust_migrations(&store, now)).expect("cust ddl");
    block_on(apply_prod_migrations(&store, now)).expect("prod ddl");
    block_on(apply_migrations(&store, now)).expect("tax ddl");

    let godown = block_on(StockLocationService::create_stock_location(
        &store, &sink, &ctx,
        CreateStockLocationInput {
            name: "Mumbai B2B Hub".to_string(),
            location_kind: Some(LocationKind::Warehouse),
            origin_state_code: Some("27".to_string()),
            gstin_branch: Some("27ABCDE1234F1Z0".to_string()),
            address: Some(StockLocationAddressInput {
                address_1: "Plot 44 MIDC".to_string(),
                city: Some("Mumbai".to_string()),
                postal_code: Some("400001".to_string()),
                province: Some("MH".to_string()),
                gst_state_code: Some("27".to_string()),
                country_code: "IN".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        },
        now,
    )).expect("create godown");
    let pin_info = lookup_india_pincode("400001", &[]).expect("valid pincode");
    assert_eq!(pin_info.state_code, "27");

    let pii_keys = CustomerPiiKeys::try_new(
        SecretString::new("0123456789abcdef0123456789abcdef"),
        SecretString::new("fedcba9876543210fedcba9876543210"),
    ).expect("keys");
    let (buyer_gstin, buyer_pan, _) = validate_gstin_with_category_and_pan(GstCategory::RegisteredRegular, Some("27AABCU9603R1ZN"), None).expect("gstin");
    let company = block_on(CustomerService::create_company(
        &store, &sink, &ctx, &pii_keys,
        CreateCompanyInput {
            parent_company_id: None,
            name: "Apex Enterprise Pvt Ltd".to_string(),
            gstin: buyer_gstin.clone(),
            gst_category: GstCategory::RegisteredRegular,
            pan_number: buyer_pan,
            tax_exempt: false, tax_code: None, payment_terms_days: 30,
            credit_limit_minor: 5_000_000, overdue_threshold_minor: 0,
            approval_threshold_minor: None, bypass_credit_check: false,
            sales_rep_user_id: None, metadata: Default::default(),
        },
        now,
    )).expect("create B2B company");

    let prod = block_on(ProductService::create_product(
        &store, &sink, &ctx,
        CreateProductInput {
            title: "Enterprise Switch".to_string(),
            hs_code: Some("851762".to_string()),
            origin_country: Some("IN".to_string()),
            ..Default::default()
        },
        now,
    )).expect("create product");
    let (inc_unit, net_unit) = strip_and_reapply_tax_inclusive(118_000, true, 1_800, Some(1_800)).expect("pricing");
    assert_eq!(inc_unit, 118_000);
    assert_eq!(net_unit, 100_000);

    let reg = block_on(TaxService::create_tax_region(
        &store, &sink, &ctx,
        CreateTaxRegionInput { country_code: "IN".into(), provider_id: Some("tp_system".into()), ..Default::default() },
        now,
    )).expect("tax region");
    let rate = block_on(TaxService::create_tax_rate(
        &store, &sink, &ctx,
        CreateTaxRateInput {
            tax_region_id: reg.id, name: "GST 18".into(), code: "GST18".into(), rate_ppm: 180_000,
            cess_ppm: 0, fixed_per_qty_minor: 0, tax_scope: TaxScope::Goods, is_default: false,
            is_combinable: false, is_compound: false, price_include_override: Some(false),
            customer_group_id: None, effective_from_ms: None, expires_at_ms: None, metadata: Default::default(),
        },
        now,
    )).expect("tax rate");
    block_on(TaxService::set_tax_rate_rules(
        &store, &sink, &ctx, &rate.id,
        vec![CreateTaxRateRuleInput { tax_rate_id: rate.id.clone(), reference: TaxRateRuleReference::Product, reference_id: prod.id.to_string(), metadata: Default::default() }],
        now,
    )).expect("rules");

    let quote = block_on(TaxService::calculate_and_sync_tax_lines(
        &store, &sink, &sf,
        &TaxCalculationContext {
            shop_id: shop.clone(), order_or_cart_id: "cart_e2e".into(), country_code: "IN".into(),
            province_code: Some("27".into()), postal_code: Some("400001".into()),
            customer_id: None, company_id: Some(company.id), customer_group_id: None,
            currency_decimal_digits: 2, automatic_taxes: true, force_tax_calculation: false,
            region_is_tax_inclusive: true, india_gst_mode: Some(GstMode::ExclusiveB2B),
            rounding_mode: Default::default(), cash_rounding_interval_minor: 0,
            shipping_strategy: Default::default(), order_discount_minor: 0, is_buyer_exempt: false,
            active_exemption_certs: vec![], tax_date_ms: now,
        },
        &[TaxableLineInput {
            line_id: "l_e2e".into(), product_id: Some(prod.id.to_string()), product_type_id: None,
            category_ids: vec![], collection_ids: vec![], tag_ids: vec![], hsn_code: Some("851762".into()),
            is_service: false, is_giftcard: false, is_discountable: true, quantity: 1,
            unit_price_minor: net_unit, line_discount_minor: 0, pref_is_tax_inclusive: None,
        }],
        &[ShippingTaxableInput { shipping_method_id: "sm".into(), shipping_option_id: None, amount_minor: 0, pref_is_tax_inclusive: None }],
        ReplacementPolicy::Replace, now,
    )).expect("sync quote");
    assert_eq!(quote.grand_total_minor, 118_000);
    block_on(TaxService::freeze_order_tax_lines(&store, &ctx, "cart_e2e", now)).expect("freeze");

    let prof = block_on(TaxService::upsert_gstin_profile(
        &store, &sink, &ctx,
        UpsertGstinProfileInput {
            seller_id: None, location_id: Some(godown.id.to_string()), gstin: "27ABCDE1234F1Z0".into(),
            legal_name: "Hub Logistics Pvt Ltd".into(), trade_name: None, address_line_1: "Plot 44".into(),
            address_line_2: None, city: "Mumbai".into(), pincode: "400001".into(), lut_number: None,
            lut_valid_from_ms: None, lut_valid_to_ms: None, fiscal_year: "2025-26".into(),
            invoice_prefix: "INV".into(), credit_note_prefix: "CN".into(),
        },
        now,
    )).expect("prof");
    block_on(TaxService::save_tax_config(
        &store, &sink, &ctx,
        SaveTaxConfigInput {
            gst_mode: GstMode::ExclusiveB2B, composition_rate_ppm: 0, default_gstin_profile_id: Some(prof.id.clone()),
            seller_state_code: godown.origin_state_code, annual_turnover_minor: 6_000_000_000,
            eway_threshold_minor: 5_000_000, einvoice_turnover_threshold_minor: 5_000_000_000,
            require_verified_gstin: false, enable_tcs_tds: false, b2cl_threshold_minor: 10_000_000,
            rounding_mode: Default::default(), cash_rounding_interval_minor: 0,
            shipping_tax_strategy: Default::default(), fixed_shipping_tax_bps: 0,
            shipping_sac_code: "996812".into(), seller_upi_vpa: None,
        },
        now,
    )).expect("cfg");

    let (inv, inv_lines) = block_on(TaxService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof.id, invoice_number_override: None,
            place_of_supply_state_code: "27".into(), buyer_gstin,
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: PartyAddressSnapshot {
                legal_name: company.name, trade_name: None, gstin: Some("27AABCU9603R1ZN".into()),
                state_code: "27".into(), address_line_1: "BKC".into(), address_line_2: None,
                city: "Mumbai".into(), pincode: "400051".into(), country_code: "IN".into(),
            },
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![GstInvoiceLineInput {
                source_line_id: "l_e2e".into(), sku: "SW-1".into(), title: prod.title,
                hsn_code: prod.hs_code.expect("hsn"), uqc: "NOS".into(), qty: 1,
                unit_price_minor: net_unit, discount_minor: 0, gst_rate_ppm: 180_000, cess_ppm: 0,
                is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
            }],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 10,
    )).expect("issue inv");
    assert_eq!(inv.total_minor, 118_000);
    assert_eq!(TaxService::build_nic_einvoice_json_v1_1(&inv, &inv_lines, &[]).expect("nic").get("Version").and_then(|v| v.as_str()), Some("1.1"));
    assert!(TaxService::render_a4_gst_invoice_pdf(&ctx, &inv, &inv_lines, "ORIGINAL").expect("pdf").starts_with(b"%PDF-1."));
    let cn = block_on(TaxService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "r1".into(), original_invoice_id: inv.id, note_kind: NoteKind::CreditNote,
            adjustment_kind: AdjustmentKind::Standard, note_number_override: None,
            reason: "Return 50%".into(), portion_numerator_minor: 1, portion_denominator_minor: 2,
        },
        now + 20,
    )).expect("cdnr");
    assert_eq!(cn.gstr_section, GstrSection::Cdnr);
    let pack = block_on(TaxService::build_and_persist_ca_monthly_pack(&store, &sink, &ctx, "202510", now + 30)).expect("pack");
    assert_eq!(pack.b2b_count, 1);
    assert_eq!(pack.cdnr_count, 1);
    assert_eq!(pack.gstr3b.outward_taxable_minor, 50_000);
}
