//! Rule precedence, combinability, precision Decimal math, exemption stripping,
//! mixed-slab shipping split, & RecordedShare refund tests (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::engine_calc::{
    allocate_recorded_share_credits, apportion_order_discount_minor, calculate_tax_summary,
    resolve_price_include,
};
use crate::engine_rules::{resolve_rates_for_target, RuleMatchTarget};
use crate::models::{
    RoundingMode, ShippingTaxStrategy, TaxLineDto, TaxLineTargetKind, TaxRateDto, TaxRateRuleDto,
    TaxRateRuleReference, TaxRegionDto, TaxScope, TaxabilityReason,
};
use crate::models_gst::{ExemptionItemOverride, ExemptionStatus, GstMode, TaxExemptionCertDto};
use crate::models_inputs::{ShippingTaxableInput, TaxCalculationContext, TaxableLineInput};
use serde_json::{Map, Value};
use std::collections::HashMap;
use storeos_kernel::types::{
    CompanyId, ShopId, TaxExemptionCertId, TaxLineId, TaxRateId, TaxRateRuleId, TaxRegionId,
};

#[allow(clippy::too_many_arguments)]
fn mk_region(
    shop: &ShopId,
    country: &str,
    province: Option<&str>,
    postal: Option<&str>,
    range: Option<(i64, i64)>,
    parent: Option<TaxRegionId>,
    provider: Option<&str>,
    default_ppm: i64,
) -> TaxRegionDto {
    TaxRegionDto {
        id: TaxRegionId::new(),
        shop_id: shop.clone(),
        country_code: country.to_string(),
        province_code: province.map(str::to_string),
        postal_pattern: postal.map(str::to_string),
        postal_range_start: range.map(|r| r.0),
        postal_range_end: range.map(|r| r.1),
        parent_id: parent,
        provider_id: provider.map(str::to_string),
        default_combinable: false,
        default_tax_rate_ppm: default_ppm,
        metadata: Map::new(),
        created_by: None,
        version: 1,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        deleted_at_ms: None,
    }
}

fn mk_rate(
    shop: &ShopId,
    reg_id: &TaxRegionId,
    code: &str,
    ppm: i64,
    scope: TaxScope,
    is_default: bool,
    is_combinable: bool,
) -> TaxRateDto {
    TaxRateDto {
        id: TaxRateId::new(),
        shop_id: shop.clone(),
        tax_region_id: reg_id.clone(),
        name: code.to_string(),
        code: code.to_string(),
        rate_ppm: ppm,
        cess_ppm: 0,
        fixed_per_qty_minor: 0,
        tax_scope: scope,
        is_default,
        is_combinable,
        is_compound: false,
        price_include_override: None,
        customer_group_id: None,
        effective_from_ms: None,
        expires_at_ms: None,
        metadata: Map::new(),
        created_by: None,
        version: 1,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        deleted_at_ms: None,
    }
}

fn mk_rule(
    shop: &ShopId,
    rate_id: &TaxRateId,
    reference: TaxRateRuleReference,
    ref_id: &str,
) -> TaxRateRuleDto {
    TaxRateRuleDto {
        id: TaxRateRuleId::new(),
        shop_id: shop.clone(),
        tax_rate_id: rate_id.clone(),
        reference,
        reference_id: ref_id.to_string(),
        metadata: Map::new(),
        created_by: None,
        created_at_ms: 1_000,
        deleted_at_ms: None,
    }
}

fn mk_line_item(id: &str, prod: Option<&str>, price: i64) -> TaxableLineInput {
    TaxableLineInput {
        line_id: id.to_string(),
        product_id: prod.map(str::to_string),
        product_type_id: None,
        category_ids: vec![],
        collection_ids: vec![],
        tag_ids: vec![],
        hsn_code: Some("610910".to_string()),
        is_service: false,
        is_giftcard: false,
        is_discountable: true,
        quantity: 1,
        unit_price_minor: price,
        line_discount_minor: 0,
        pref_is_tax_inclusive: None,
    }
}

fn base_ctx(shop: ShopId, country: &str, province: Option<&str>) -> TaxCalculationContext {
    TaxCalculationContext {
        shop_id: shop,
        order_or_cart_id: "cart_01".to_string(),
        country_code: country.to_string(),
        province_code: province.map(str::to_string),
        postal_code: None,
        customer_id: None,
        company_id: None,
        customer_group_id: None,
        currency_decimal_digits: 2,
        automatic_taxes: true,
        force_tax_calculation: false,
        region_is_tax_inclusive: false,
        india_gst_mode: None,
        rounding_mode: RoundingMode::PerLine,
        cash_rounding_interval_minor: 0,
        shipping_strategy: ShippingTaxStrategy::HighestItemRate,
        order_discount_minor: 0,
        is_buyer_exempt: false,
        active_exemption_certs: Vec::new(),
        tax_date_ms: 5_000,
    }
}

#[test]
fn rule_precedence_postal_specificity_window_group_and_combinability() {
    let shop = ShopId::new();
    let us_root = mk_region(&shop, "US", None, None, None, None, Some("tp_system"), 0);
    let ca_state = mk_region(
        &shop,
        "US",
        Some("CA"),
        None,
        None,
        Some(us_root.id.clone()),
        None,
        0,
    );
    let ca_zip_range = mk_region(
        &shop,
        "US",
        Some("CA"),
        None,
        Some((90_000, 90_999)),
        Some(ca_state.id.clone()),
        None,
        0,
    );

    let federal_default = mk_rate(&shop, &us_root.id, "FED", 20_000, TaxScope::All, true, false);
    let mut ca_state_rate = mk_rate(&shop, &ca_state.id, "CA_STATE", 60_000, TaxScope::All, true, true);
    ca_state_rate.effective_from_ms = Some(1_000);
    ca_state_rate.expires_at_ms = Some(10_000);
    let local_zip_prod = mk_rate(&shop, &ca_zip_range.id, "LA_PROD", 88_750, TaxScope::All, false, false);
    let rule = mk_rule(&shop, &local_zip_prod.id, TaxRateRuleReference::Product, "prod_luxury");

    let mut ctx = base_ctx(shop.clone(), "US", Some("CA"));
    ctx.postal_code = Some("90210".to_string());
    let target_prod = RuleMatchTarget {
        target_kind: TaxLineTargetKind::LineItem,
        product_id: Some("prod_luxury".to_string()),
        product_type_id: None,
        category_ids: vec![],
        collection_ids: vec![],
        tag_ids: vec![],
        hsn_code: None,
        is_service: false,
        shipping_option_id: None,
    };

    // Postal range product rule beats state default; non-combinable stops stack.
    let res = resolve_rates_for_target(
        &[us_root.clone(), ca_state.clone(), ca_zip_range.clone()],
        &[federal_default.clone(), ca_state_rate.clone(), local_zip_prod.clone()],
        &[rule],
        &ctx,
        &target_prod,
    );
    assert_eq!(res.len(), 1);
    assert_eq!(res.first().map(|r| r.code.as_str()), Some("LA_PROD"));
    assert_eq!(res.first().map(|r| r.rate_ppm), Some(88_750));

    // Other product on CA falls back to CA_STATE (combinable) + direct parent US root FED => 2 rates!
    let target_other = RuleMatchTarget {
        target_kind: TaxLineTargetKind::LineItem,
        product_id: Some("prod_basic".to_string()),
        product_type_id: None,
        category_ids: vec![],
        collection_ids: vec![],
        tag_ids: vec![],
        hsn_code: None,
        is_service: false,
        shipping_option_id: None,
    };
    let mut ca_combinable = ca_state_rate.clone();
    ca_combinable.tax_region_id = ca_state.id.clone();
    // Point ca_state parent to us_root and match without postal hit:
    let mut ctx_no_zip = ctx.clone();
    ctx_no_zip.postal_code = Some("94105".to_string());
    let res2 = resolve_rates_for_target(
        &[us_root, ca_state, ca_zip_range],
        &[federal_default, ca_combinable],
        &[],
        &ctx_no_zip,
        &target_other,
    );
    assert_eq!(res2.len(), 2);
    assert_eq!(res2.iter().map(|r| r.rate_ppm).sum::<i64>(), 80_000);
}

#[test]
fn price_include_precedence_and_exemption_strip_invariant() {
    // Tier 3 (india_gst_mode = ExclusiveB2B) overrides Tier 4 (region_is_tax_inclusive = true)!
    assert!(!resolve_price_include(
        None,
        None,
        Some(GstMode::ExclusiveB2B),
        "IN",
        true
    ));
    assert!(resolve_price_include(
        None,
        None,
        Some(GstMode::MrpInclusive),
        "IN",
        false
    ));

    let shop = ShopId::new();
    let in_root = mk_region(&shop, "IN", None, None, None, None, Some("tp_system"), 180_000);
    let gst18 = mk_rate(&shop, &in_root.id, "GST18", 180_000, TaxScope::All, true, false);
    let cert = TaxExemptionCertDto {
        id: TaxExemptionCertId::new(),
        shop_id: shop.clone(),
        customer_id: None,
        company_id: Some(CompanyId::new()),
        country_code: "IN".to_string(),
        state_code: Some("27".to_string()),
        reason_code: "SEZ_LUT".to_string(),
        certificate_number: "LUT-25".to_string(),
        status: ExemptionStatus::Verified,
        valid_from_ms: 1_000,
        expires_at_ms: Some(100_000),
        item_overrides: vec![ExemptionItemOverride {
            item_id: "line_1".to_string(),
            is_exempt: true,
            reason_code: "SEZ_LUT".to_string(),
        }],
        version: 1,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
    };

    let mut ctx = base_ctx(shop.clone(), "IN", Some("27"));
    ctx.region_is_tax_inclusive = true;
    ctx.india_gst_mode = Some(GstMode::MrpInclusive);
    ctx.active_exemption_certs = vec![cert];

    let mut line = mk_line_item("line_1", Some("p1"), 118_000);
    line.pref_is_tax_inclusive = Some(true);

    let summary = calculate_tax_summary(&ctx, &[line], &[], &[in_root], &[gst18], &[]).expect("calc ok");
    assert_eq!(summary.net_total_minor, 100_000);
    assert_eq!(summary.tax_total_minor, 0);
    assert_eq!(summary.grand_total_minor, 100_000);
    assert_eq!(
        summary.tax_lines.first().map(|l| l.taxability_reason),
        Some(TaxabilityReason::CustomerExempt)
    );
}

#[test]
fn proportional_mixed_slab_shipping_jpy_zero_decimal_and_recorded_share_refunds() {
    let shop = ShopId::new();
    let in_root = mk_region(&shop, "IN", None, None, None, None, Some("tp_system"), 0);
    let r5 = mk_rate(&shop, &in_root.id, "GST5", 50_000, TaxScope::All, false, false);
    let r18 = mk_rate(&shop, &in_root.id, "GST18", 180_000, TaxScope::All, false, false);
    let rule5 = mk_rule(&shop, &r5.id, TaxRateRuleReference::Product, "p_food");
    let rule18 = mk_rule(&shop, &r18.id, TaxRateRuleReference::Product, "p_elec");

    let mut ctx = base_ctx(shop.clone(), "IN", Some("27"));
    ctx.india_gst_mode = Some(GstMode::ExclusiveB2B);
    ctx.shipping_strategy = ShippingTaxStrategy::ProportionalSplit;

    let mut items = vec![
        mk_line_item("l_food", Some("p_food"), 100_000),
        mk_line_item("l_elec", Some("p_elec"), 100_000),
    ];
    if let Some(f) = items.get_mut(0) {
        f.hsn_code = Some("1006".to_string());
    }
    if let Some(e) = items.get_mut(1) {
        e.hsn_code = Some("8517".to_string());
    }
    let ship = ShippingTaxableInput {
        shipping_method_id: "sm_1".to_string(),
        shipping_option_id: None,
        amount_minor: 10_000, // 50% at 5% (250) + 50% at 18% (900) => 1,150 total shipping tax!
        pref_is_tax_inclusive: None,
    };

    let res = calculate_tax_summary(&ctx, &items, &[ship], std::slice::from_ref(&in_root), &[r5, r18], &[rule5, rule18])
        .expect("mixed proportional split");
    let ship_tax: i64 = res
        .tax_lines
        .iter()
        .filter(|l| l.target_kind == TaxLineTargetKind::ShippingMethod)
        .map(|l| l.tax_minor)
        .sum();
    assert_eq!(ship_tax, 1_150);
    assert_eq!(res.tax_total_minor, 5_000 + 18_000 + 1_150);

    // Promo apportionment test: odd 100 across 2 equal lines => sums exactly to 100
    let disc = apportion_order_discount_minor(&items, 101).expect("disc");
    assert_eq!(disc.iter().sum::<i64>(), 101);

    // JPY zero-decimal inclusive gross preservation
    let jp_root = mk_region(&shop, "JP", None, None, None, None, Some("tp_system"), 100_000);
    let jpy_10 = mk_rate(&shop, &jp_root.id, "JCT10", 100_000, TaxScope::All, true, false);
    let mut jp_ctx = base_ctx(shop.clone(), "JP", None);
    jp_ctx.currency_decimal_digits = 0;
    jp_ctx.region_is_tax_inclusive = true;
    let jp_item = mk_line_item("l_jp", None, 1_000);
    let jp_sum = calculate_tax_summary(&jp_ctx, &[jp_item], &[], &[jp_root], &[jpy_10], &[]).expect("jp ok");
    assert_eq!(jp_sum.grand_total_minor, 1_000);
    assert_eq!(jp_sum.net_total_minor + jp_sum.tax_total_minor, 1_000);

    // RecordedShare refund allocation across 3 partial returns never over-refunds 1 paisa
    let orig = vec![
        TaxLineDto {
            id: TaxLineId::new(),
            shop_id: shop.clone(),
            target_kind: TaxLineTargetKind::LineItem,
            target_id: "l1".to_string(),
            order_or_cart_id: "ord_1".to_string(),
            provider_id: "tp_system".to_string(),
            tax_rate_id: None,
            code: "CGST9".to_string(),
            description: None,
            rate_ppm: 90_000,
            amount_minor: 50,
            is_inclusive: true,
            is_manual: false,
            is_frozen: true,
            taxability_reason: TaxabilityReason::StandardRated,
            country_code: "IN".to_string(),
            state_code: Some("27".to_string()),
            original_tax_line_id: None,
            data: Value::Object(Map::new()),
            metadata: Map::new(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        },
        TaxLineDto {
            id: TaxLineId::new(),
            shop_id: shop,
            target_kind: TaxLineTargetKind::LineItem,
            target_id: "l1".to_string(),
            order_or_cart_id: "ord_1".to_string(),
            provider_id: "tp_system".to_string(),
            tax_rate_id: None,
            code: "SGST9".to_string(),
            description: None,
            rate_ppm: 90_000,
            amount_minor: 50,
            is_inclusive: true,
            is_manual: false,
            is_frozen: true,
            taxability_reason: TaxabilityReason::StandardRated,
            country_code: "IN".to_string(),
            state_code: Some("27".to_string()),
            original_tax_line_id: None,
            data: Value::Object(Map::new()),
            metadata: Map::new(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        },
    ];
    // Sequential partial returns (1/3 of remaining -> 1/2 -> 1/1 -> extra retry) drain exact 100 without over-refunding.
    let mut credited = HashMap::new();
    for (num, den) in [(1, 3), (1, 2), (1, 1), (1, 1)] {
        let step = allocate_recorded_share_credits(&orig, num, den, &credited).expect("step");
        for (id, amt) in step {
            *credited.entry(id).or_insert(0) += amt;
        }
    }
    let total_credited: i64 = credited.values().sum();
    assert_eq!(total_credited, 100);
}
