//! Regression tests covering rule-engine CustomerGroup/compound/cess/fixed-per-qty,
//! inclusive penny preservation, shipping exemptions & RBAC storefront isolation (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::calculation_service::TaxCalculationService;
use crate::engine_calc::calculate_tax_summary;
use crate::migrations::apply_migrations;
use crate::models::{
    ReplacementPolicy, RoundingMode, ShippingTaxStrategy, TaxLineTargetKind, TaxRateRuleReference,
    TaxScope, TaxabilityReason,
};
use crate::models_gst::{
    ExemptionItemOverride, ExemptionStatus, GstMode, TaxExemptionCertDto, TaxIdentifierKind,
};
use crate::models_inputs::{
    CreateTaxRateInput, CreateTaxRateRuleInput, CreateTaxRegionInput, ShippingTaxableInput,
    TaxCalculationContext, TaxableLineInput,
};
use crate::repository::TaxRepository;
use crate::service::TaxService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use serde_json::Map;
use storeos_kernel::types::{
    Actor, CurrencyCode, CustomerId, EngineError, RequestContext, SecretString, ShopId,
    SubscriptionState, TaxExemptionCertId, UserId,
};

fn base_calc_ctx(shop: ShopId, doc_id: &str, mode: Option<GstMode>, now: i64) -> TaxCalculationContext {
    TaxCalculationContext {
        shop_id: shop,
        order_or_cart_id: doc_id.to_string(),
        country_code: "IN".to_string(),
        province_code: Some("27".to_string()),
        postal_code: Some("400001".to_string()),
        customer_id: None,
        company_id: None,
        customer_group_id: None,
        currency_decimal_digits: 2,
        automatic_taxes: true,
        force_tax_calculation: false,
        region_is_tax_inclusive: false,
        india_gst_mode: mode,
        rounding_mode: RoundingMode::PerLine,
        cash_rounding_interval_minor: 0,
        shipping_strategy: ShippingTaxStrategy::HighestItemRate,
        order_discount_minor: 0,
        is_buyer_exempt: false,
        active_exemption_certs: Vec::new(),
        tax_date_ms: now,
    }
}

fn simple_item(line_id: &str, price: i64, qty: i64) -> TaxableLineInput {
    TaxableLineInput {
        line_id: line_id.to_string(),
        product_id: None,
        product_type_id: None,
        category_ids: Vec::new(),
        collection_ids: Vec::new(),
        tag_ids: Vec::new(),
        hsn_code: None,
        is_service: false,
        is_giftcard: false,
        is_discountable: true,
        quantity: qty,
        unit_price_minor: price,
        line_discount_minor: 0,
        pref_is_tax_inclusive: None,
    }
}

#[test]
fn customer_group_rule_compound_cess_fixed_and_penny_preserve() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");

    let ca_root = block_on(TaxService::create_tax_region(
        &store, &sink, &ctx,
        CreateTaxRegionInput {
            country_code: "CA".to_string(), province_code: None, postal_pattern: None,
            postal_range_start: None, postal_range_end: None, parent_id: None, provider_id: None,
            default_combinable: true, default_tax_rate_ppm: 50_000, metadata: Map::new(),
        },
        now,
    )).expect("ca root");

    let qc = block_on(TaxService::create_tax_region(
        &store, &sink, &ctx,
        CreateTaxRegionInput {
            country_code: "CA".to_string(), province_code: Some("QC".to_string()), postal_pattern: None,
            postal_range_start: None, postal_range_end: None, parent_id: Some(ca_root.id.clone()),
            provider_id: None, default_combinable: true, default_tax_rate_ppm: 0, metadata: Map::new(),
        },
        now,
    )).expect("qc");

    let gst = block_on(TaxService::create_tax_rate(
        &store, &sink, &ctx,
        CreateTaxRateInput {
            tax_region_id: ca_root.id, name: "CA GST".to_string(), code: "GST5".to_string(),
            rate_ppm: 50_000, cess_ppm: 0, fixed_per_qty_minor: 0, tax_scope: TaxScope::All,
            is_default: true, is_combinable: true, is_compound: false, price_include_override: None,
            customer_group_id: None, effective_from_ms: None, expires_at_ms: None, metadata: Map::new(),
        },
        now,
    )).expect("gst");

    // 10% compound on GST5 (cumulative 1.05 * 1.10 = 1.155 -> 1550 on 10000!)
    let _qst = block_on(TaxService::create_tax_rate(
        &store, &sink, &ctx,
        CreateTaxRateInput {
            tax_region_id: qc.id.clone(), name: "QC Compound".to_string(), code: "QST10".to_string(),
            rate_ppm: 100_000, cess_ppm: 0, fixed_per_qty_minor: 0, tax_scope: TaxScope::All,
            is_default: true, is_combinable: true, is_compound: true, price_include_override: None,
            customer_group_id: None, effective_from_ms: None, expires_at_ms: None, metadata: Map::new(),
        },
        now,
    )).expect("qst");

    let mut ca_ctx = base_calc_ctx(shop.clone(), "cart_comp_1", None, now);
    ca_ctx.country_code = "CA".to_string();
    ca_ctx.province_code = Some("QC".to_string());
    let exc = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store, &sink, &ctx, &ca_ctx, &[simple_item("l1", 10_000, 1)], &[], ReplacementPolicy::Replace, now + 1,
    )).expect("comp excl");
    assert_eq!(exc.net_total_minor, 10_000);
    assert_eq!(exc.tax_total_minor, 1_550);
    assert_eq!(exc.grand_total_minor, 11_550);

    // Inclusive compound strips 11_550 cleanly back to 10_000!
    ca_ctx.region_is_tax_inclusive = true;
    ca_ctx.order_or_cart_id = "cart_comp_inc".to_string();
    let inc_sum = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store, &sink, &ctx, &ca_ctx, &[simple_item("l1", 11_550, 1)], &[], ReplacementPolicy::None, now + 2,
    )).expect("comp incl");
    assert_eq!(inc_sum.net_total_minor, 10_000);
    assert_eq!(inc_sum.tax_total_minor, 1_550);

    // Non-compound CustomerGroup rule with cess_ppm + fixed_per_qty_minor + inclusive 1000 @ 18% penny check
    let _vip_cess_rate = {
        let r = block_on(TaxService::create_tax_rate(
            &store, &sink, &ctx,
            CreateTaxRateInput {
                tax_region_id: gst.tax_region_id.clone(), name: "VIP Cess".to_string(), code: "VIP30".to_string(),
                rate_ppm: 180_000, cess_ppm: 120_000, fixed_per_qty_minor: 500, tax_scope: TaxScope::Goods,
                is_default: false, is_combinable: false, is_compound: false, price_include_override: Some(false),
                customer_group_id: None, effective_from_ms: None, expires_at_ms: None, metadata: Map::new(),
            },
            now + 3,
        )).expect("vip rate");
        block_on(TaxService::create_tax_rate_rules(
            &store, &sink, &ctx,
            vec![CreateTaxRateRuleInput {
                tax_rate_id: r.id.clone(), reference: TaxRateRuleReference::CustomerGroup,
                reference_id: "grp_vip".to_string(), metadata: Map::new(),
            }],
            now + 4,
        )).expect("vip rule");
        r
    };
    let mut vip_ctx = ca_ctx.clone();
    vip_ctx.province_code = None;
    vip_ctx.customer_group_id = Some("grp_vip".to_string());
    let vip_sum = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store, &sink, &ctx, &vip_ctx, &[simple_item("l1", 10_000, 2)], &[], ReplacementPolicy::None, now + 5,
    )).expect("vip sum");
    // 20_000 * (18% + 12% = 30%) = 6_000 + (2 * 500 = 1_000) = 7_000
    assert_eq!(vip_sum.tax_total_minor, 7_000);

    // India MrpInclusive 1000 @ 18% preserves all pennies (847 + 153 == 1000, never 999!)
    let in_reg = block_on(TaxService::create_tax_region(
        &store, &sink, &ctx,
        CreateTaxRegionInput {
            country_code: "IN".to_string(), province_code: None, postal_pattern: None,
            postal_range_start: None, postal_range_end: None, parent_id: None, provider_id: None,
            default_combinable: false, default_tax_rate_ppm: 180_000, metadata: Map::new(),
        },
        now + 6,
    )).expect("in reg");
    let _ship_rate = block_on(TaxService::create_tax_rate(
        &store, &sink, &ctx,
        CreateTaxRateInput {
            tax_region_id: in_reg.id.clone(), name: "Ship 18".to_string(), code: "SH18".to_string(),
            rate_ppm: 180_000, cess_ppm: 0, fixed_per_qty_minor: 0, tax_scope: TaxScope::Shipping,
            is_default: true, is_combinable: false, is_compound: false, price_include_override: None,
            customer_group_id: None, effective_from_ms: None, expires_at_ms: None, metadata: Map::new(),
        },
        now + 7,
    )).expect("ship rate");

    let mrp_ctx = base_calc_ctx(shop.clone(), "cart_1000", Some(GstMode::MrpInclusive), now + 8);
    let p_sum = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store, &sink, &ctx, &mrp_ctx, &[simple_item("l_penny", 1_000, 1)], &[], ReplacementPolicy::None, now + 8,
    )).expect("penny mrp");
    assert_eq!(p_sum.net_total_minor, 847);
    assert_eq!(p_sum.tax_total_minor, 153);
    assert_eq!(p_sum.grand_total_minor, 1_000);

    // Shipping exemption applies even under FixedRateBps!
    let regs = block_on(TaxRepository::list_active_regions_for_country(&store, &shop, "IN")).expect("regs");
    let rids: Vec<_> = regs.iter().map(|r| r.id.clone()).collect();
    let rates = block_on(TaxRepository::find_rates_by_region_ids(&store, &shop, &rids)).expect("rates");
    let mut ship_ex_ctx = base_calc_ctx(shop, "cart_ship_ex", Some(GstMode::ExclusiveB2B), now + 9);
    ship_ex_ctx.shipping_strategy = ShippingTaxStrategy::FixedRateBps;
    ship_ex_ctx.is_buyer_exempt = true;
    let ship_sum = calculate_tax_summary(
        &ship_ex_ctx,
        &[simple_item("l1", 10_000, 1)],
        &[ShippingTaxableInput {
            shipping_method_id: "sm_1".to_string(), shipping_option_id: None,
            amount_minor: 5_000, pref_is_tax_inclusive: None,
        }],
        &regs, &rates, &[],
    ).expect("ship ex");
    assert_eq!(ship_sum.tax_total_minor, 0);
    let sm_line = ship_sum.tax_lines.iter().find(|l| l.target_kind == TaxLineTargetKind::ShippingMethod).expect("sm line");
    assert_eq!(sm_line.taxability_reason, TaxabilityReason::CustomerExempt);
}

#[test]
fn rbac_platform_admin_write_blocked_and_storefront_spoofed_exemption_ignored() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");

    let _reg = block_on(TaxService::create_tax_region(
        &store, &sink, &ctx,
        CreateTaxRegionInput {
            country_code: "IN".to_string(), province_code: None, postal_pattern: None,
            postal_range_start: None, postal_range_end: None, parent_id: None, provider_id: None,
            default_combinable: false, default_tax_rate_ppm: 180_000, metadata: Map::new(),
        },
        now,
    )).expect("in reg");

    // PlatformAdmin is read-only: Replace sync MUST be Forbidden!
    let p_admin = RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin { user_id: UserId::new() },
        CurrencyCode::INR,
        SubscriptionState::Active,
    ).expect("p admin");
    let cctx = base_calc_ctx(shop.clone(), "cart_rbac", Some(GstMode::ExclusiveB2B), now + 1);
    assert!(matches!(
        block_on(TaxCalculationService::calculate_and_sync_tax_lines(
            &store, &sink, &p_admin, &cctx, &[simple_item("l1", 10_000, 1)], &[], ReplacementPolicy::Replace, now + 1,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Storefront passing spoofed is_buyer_exempt & fake verified cert CANNOT zero out tax!
    let sf = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let mut spoof_ctx = cctx;
    spoof_ctx.is_buyer_exempt = true;
    spoof_ctx.active_exemption_certs.push(TaxExemptionCertDto {
        id: TaxExemptionCertId::new(), shop_id: shop, customer_id: None, company_id: None,
        country_code: "IN".to_string(), state_code: None, reason_code: "FAKE".to_string(),
        certificate_number: "FAKE-1".to_string(), status: ExemptionStatus::Verified,
        valid_from_ms: 0, expires_at_ms: None,
        item_overrides: vec![ExemptionItemOverride {
            item_id: "l1".to_string(),
            is_exempt: true,
            reason_code: "FAKE".to_string(),
        }],
        version: 1, created_at_ms: now, updated_at_ms: now,
    });
    let sum = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store, &sink, &sf, &spoof_ctx, &[simple_item("l1", 10_000, 1)], &[], ReplacementPolicy::Replace, now + 2,
    )).expect("sf calc");
    assert_eq!(sum.tax_total_minor, 1_800);

    // PublishableStorefront blocked from unsealing TaxIdentifiers
    let key = SecretString::new("0123456789abcdef0123456789abcdef");
    assert!(matches!(
        block_on(TaxService::resolve_tax_identifier(&store, &sf, &key, None, None, None, TaxIdentifierKind::Gstin)),
        Err(EngineError::Forbidden { .. })
    ));
}
