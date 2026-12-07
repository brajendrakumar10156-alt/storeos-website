//! Precision decimals (`0/2/3/4`), charm endings, FX fallback, formula round-before-surcharge,
//! margin/discount clamps, cross-zone tax-inclusive math, and COD selling price suggestions.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreatePriceSetInput, UpsertCurrencyPricingRuleInput, UpsertPriceInput,
    UpsertPricePreferenceInput,
};
use crate::models::FormulaMode;
use crate::precision::{
    apply_charm_ending_universal, apply_formula_pipeline, parse_major_decimal_strict,
    strip_and_reapply_tax_inclusive, suggest_cod_selling_price,
};
use crate::test_sqlite::{
    base_eval_ctx, make_fixed_price_in, owner_ctx, RealSqliteStore, RecordingEventSink,
};
use crate::PricingService;
use futures::executor::block_on;
use rust_decimal::Decimal;
use std::collections::HashMap;
use std::str::FromStr;
use storeos_currency::{CurrencyRateFactorDto, FxExchangeTable};
use storeos_kernel::types::{CurrencyCode, ShopId, VariantId};

#[test]
fn strict_decimal_parsing_across_all_4_iso_tiers_and_sub_minor_rejection() {
    // 0-decimal JPY
    assert_eq!(
        parse_major_decimal_strict("1500", CurrencyCode::JPY).expect("jpy"),
        (1500, "1500".to_string())
    );
    assert!(parse_major_decimal_strict("1500.5", CurrencyCode::JPY).is_err());

    // 2-decimal INR
    assert_eq!(
        parse_major_decimal_strict("499.50", CurrencyCode::INR).expect("inr"),
        (49_950, "499.50".to_string())
    );
    assert!(parse_major_decimal_strict("499.505", CurrencyCode::INR).is_err());
    assert!(parse_major_decimal_strict("-10.00", CurrencyCode::INR).is_err());

    // 3-decimal KWD
    assert_eq!(
        parse_major_decimal_strict("1.250", CurrencyCode::KWD).expect("kwd"),
        (1_250, "1.250".to_string())
    );
    assert!(parse_major_decimal_strict("1.2505", CurrencyCode::KWD).is_err());

    // 4-decimal CLF
    assert_eq!(
        parse_major_decimal_strict("2.5000", CurrencyCode::CLF).expect("clf"),
        (25_000, "2.5000".to_string())
    );
    assert!(parse_major_decimal_strict("2.50001", CurrencyCode::CLF).is_err());
}

#[test]
fn formula_pipeline_rounds_before_surcharge_and_charm_never_inflates() {
    // CostPlus: cost = 100_00 (Rs 100), +33.33% -> 133_33, round nearest 500 -> 135_00, surcharge +100 -> 136_00
    let out = apply_formula_pipeline(
        0,
        None,
        Some(10_000),
        FormulaMode::CostPlus,
        3333,
        Some(500),
        100,
    )
    .expect("formula cost_plus");
    assert_eq!(out, 13_600);

    // Universal charm ending: never inflates above base, never zeroes tiny amounts
    let inr_rule = crate::models::CurrencyPricingRuleDto {
        id: storeos_kernel::types::CurrencyPricingRuleId::new(),
        shop_id: ShopId::new(),
        currency_code: CurrencyCode::INR,
        charm_ending_minor: Some(99),
        fx_margin_bps: 0,
        is_enabled: true,
        updated_at_ms: 1,
    };
    assert_eq!(
        apply_charm_ending_universal(49_950, CurrencyCode::INR, Some(&inr_rule)).expect("inr"),
        49_899
    );
    assert_eq!(
        apply_charm_ending_universal(80, CurrencyCode::INR, Some(&inr_rule)).expect("tiny"),
        80
    );

    let kwd_rule = crate::models::CurrencyPricingRuleDto {
        currency_code: CurrencyCode::KWD,
        charm_ending_minor: Some(950),
        ..inr_rule.clone()
    };
    assert_eq!(
        apply_charm_ending_universal(2_550, CurrencyCode::KWD, Some(&kwd_rule)).expect("kwd"),
        1_950
    );
}

#[test]
fn cross_zone_tax_strip_and_cod_suggestion_exact() {
    // 118.00 INR inclusive of 18% GST -> pre_tax = 100.00 -> re-grossed at 5% export/slab = 105.00
    let (re_grossed, net) =
        strip_and_reapply_tax_inclusive(11_800, true, 1800, Some(500)).expect("tax strip");
    assert_eq!(net, 10_000);
    assert_eq!(re_grossed, 10_500);

    // COD selling price: cost 100.00 + target_margin 50.00, 2.5% COD fee -> 15000 / 0.975 = 15385
    let cod = suggest_cod_selling_price(10_000, 250, 5_000).expect("cod");
    assert_eq!(cod, 15_385);
}

#[test]
fn fx_fallback_applies_margin_charm_and_margin_floor_guards() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let now = 1_700_000_000_000;
        PricingService::apply_migrations(&store, now)
            .await
            .expect("migrations");

        // Configure USD FX charm (.99) + 2% FX margin buffer
        PricingService::upsert_currency_pricing_rule(
            &store,
            &sink,
            &ctx,
            UpsertCurrencyPricingRuleInput {
                currency_code: CurrencyCode::USD,
                charm_ending_minor: Some(99),
                fx_margin_bps: 200,
                is_enabled: true,
            },
            now,
        )
        .await
        .expect("curr rule");

        // Configure INR currency-level tax inclusive (18%) preference and confirm persisted ID returns
        let pref = PricingService::upsert_price_preference(
            &store,
            &sink,
            &ctx,
            UpsertPricePreferenceInput {
                attribute: "currency_code".to_string(),
                value: Some("INR".to_string()),
                is_tax_inclusive: true,
                default_tax_bps: 1800,
            },
            now,
        )
        .await
        .expect("pref");
        let listed_prefs = PricingService::list_price_preferences(&store, &ctx)
            .await
            .expect("list prefs");
        assert_eq!(listed_prefs.first().expect("pref").id, pref.id);

        // Price set in INR only (Rs 1000.00), with cost floor Rs 600.00 + min margin Rs 100.00
        let mut base_in = make_fixed_price_in(CurrencyCode::INR, "1000.00");
        base_in.cost_minor = Some(60_000);
        base_in.min_margin_minor = Some(10_000);
        base_in.max_discount_bps = Some(2500);
        let ps = PricingService::create_price_set(
            &store,
            &sink,
            &ctx,
            CreatePriceSetInput {
                variant_id: VariantId::new(),
                title: Some("Cotton Kurta".to_string()),
                metadata: Default::default(),
                prices: vec![base_in],
            },
            now,
        )
        .await
        .expect("create price set");

        // FX rate: 1 INR = 0.012 USD (1000 INR = $12.00 + 2% = $12.24 -> charm .99 = $11.99)
        let mut rates = HashMap::new();
        rates.insert(
            CurrencyCode::USD,
            CurrencyRateFactorDto {
                currency: CurrencyCode::USD,
                to_factor: Decimal::from_str("0.012").expect("dec"),
                from_factor: Decimal::from_str("83.3333").expect("inv"),
            },
        );
        let fx_table = FxExchangeTable {
            base_currency: CurrencyCode::INR,
            rates,
            expires_at_ms: now + 60_000,
        };

        let usd_eval = base_eval_ctx(CurrencyCode::USD, 2);
        let quotes = PricingService::calculate_prices(
            &store,
            &ctx,
            vec![ps.price_set.id.clone()],
            &usd_eval,
            Some(&fx_table),
            None,
            now,
        )
        .await
        .expect("calc usd");
        let q = quotes.first().expect("usd quote");
        assert!(q.fx_converted);
        assert_eq!(q.calculated_unit_minor, 1_199);
        assert_eq!(q.line_total_minor, 2_398);

        // Strict below-cost write guard rejects price below cost + min_margin
        let below_cost = UpsertPriceInput {
            id: None,
            expected_version: None,
            price_list_id: None,
            title: None,
            currency_code: CurrencyCode::INR,
            amount_major_str: Some("500.00".to_string()),
            amount_minor: None,
            compare_at_minor: None,
            cost_minor: Some(60_000),
            min_margin_minor: Some(10_000),
            max_margin_minor: None,
            max_discount_bps: None,
            formula_mode: FormulaMode::Fixed,
            formula_bps: 0,
            formula_round_multiple: None,
            formula_surcharge_minor: 0,
            min_quantity: 1,
            max_quantity: None,
            seller_id: None,
            rules: Vec::new(),
            enforce_cost_floor: true,
        };
        assert!(PricingService::upsert_prices(
            &store,
            &sink,
            &ctx,
            &ps.price_set.id,
            vec![below_cost],
            now + 10,
        )
        .await
        .is_err());
    });
}
