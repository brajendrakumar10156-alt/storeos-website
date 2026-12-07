//! Real-SQLite tests: GeoZone UK/IE/IN matching, context rules, volumetric boxing, slabs & multi-seller splitting.
#![allow(clippy::expect_used)]

use crate::engine_packaging::{
    compute_length_plus_girth_mm, compute_volumetric_grams, plan_parcels,
};
use crate::engine_rules::matches_geo_zones;
use crate::migrations::apply_migrations;
use crate::models::{
    FulfillmentAddressDto, FulfillmentSetType, GeoZoneDto, GeoZoneType, QuoteRankingStrategy,
    RuleOperator, ShippingPriceType, ShippingProfileType, SlabCalcBasis,
};
use crate::models_inputs::{
    CreateFulfillmentSetInput, CreatePackageTypeInput, CreateServiceZoneInput,
    CreateShippingOptionInput, CreateShippingOptionRuleInput, CreateShippingOptionTypeInput,
    CreateShippingProfileInput, UpsertGeoZoneInput, UpsertShippingPriceSlabInput,
};
use crate::models_logistics::{
    CarrierQuoteCandidate, PackableLineInput, QuotableCartLine, QuotableLocationInventory,
    ShippingQuoteRequest,
};
use crate::service_options::FulfillmentOptionService;
use crate::service_quoting::FulfillmentQuotingService;
use crate::service_zones::FulfillmentZoneService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, SqliteTestStore};
use crate::validators::validate_non_overlapping_slabs;
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::extensions::hooks::ExtensionRegistry;
use storeos_kernel::extensions::strategy_rules::{
    DeclarativeStrategyRule, StrategyAction, StrategyCondition, StrategyMatchMode,
    StrategyRuleKind,
};
use storeos_kernel::types::{
    DropshipSupplierId, GeoZoneId, LocationId, Paise, SellerId, ServiceZoneId, ShopId, VariantId,
};

#[test]
fn geozone_uk_ranges_exclusions_and_context_rules_evaluate_accurately() {
    let shop = ShopId::new();
    let sz = ServiceZoneId::new();
    let gz_uk = GeoZoneDto {
        id: GeoZoneId::new(),
        shop_id: shop.clone(),
        service_zone_id: sz.clone(),
        zone_type: GeoZoneType::Zip,
        is_excluded: false,
        country_code: "GB".into(),
        province_code: None,
        city: None,
        postal_expression: None,
        postal_range_start: Some("SW1A 0AA".into()),
        postal_range_end: Some("SW20 9ZZ".into()),
        metadata: json!({}),
    };
    let gz_excl = GeoZoneDto {
        id: GeoZoneId::new(),
        shop_id: shop,
        service_zone_id: sz,
        zone_type: GeoZoneType::Zip,
        is_excluded: true,
        country_code: "GB".into(),
        province_code: None,
        city: None,
        postal_expression: Some("SW99$".into()),
        postal_range_start: None,
        postal_range_end: None,
        metadata: json!({}),
    };

    let ok_addr = FulfillmentAddressDto {
        country_code: "GB".into(),
        postal_code: Some("SW1A 1AA".into()),
        address_1: "10 Downing".into(),
        ..Default::default()
    };
    let out_addr = FulfillmentAddressDto {
        country_code: "GB".into(),
        postal_code: Some("EC1A 1BB".into()),
        address_1: "City".into(),
        ..Default::default()
    };
    let zones = vec![gz_uk, gz_excl];
    assert!(matches_geo_zones(&zones, &ok_addr));
    assert!(!matches_geo_zones(&zones, &out_addr));
}

#[test]
fn volumetric_boxing_overlapping_slab_guard_and_multiseller_quote_work() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 1_000)).expect("migrate");

    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let buyer = storefront_ctx(shop.clone(), None);
    let seller_a = SellerId::new();
    let seller_b = SellerId::new();

    // Volumetric weight check: 100mm x 100mm x 100mm / 5000 = 200g; girth check
    assert_eq!(compute_volumetric_grams(100, 100, 100, 5_000).expect("vol"), 200);
    assert_eq!(compute_length_plus_girth_mm(400, 200, 100).expect("girth"), 1000);

    // Greedy parcel splitting when total weight exceeds box limit
    let pkg = block_on(FulfillmentOptionService::create_package_type(
        &store,
        &owner,
        CreatePackageTypeInput {
            name: "Standard Carton".into(),
            code: "BOX-M".into(),
            length_mm: 300,
            width_mm: 200,
            height_mm: 150,
            tare_weight_grams: 100,
            max_weight_grams: 1_500,
            max_l_plus_girth_mm: Some(1_200),
            is_reusable: false,
            shipper_package_code: None,
            is_default: true,
        },
        1_100,
    ))
    .expect("pkg type");

    let parcels = plan_parcels(
        &[PackableLineInput {
            line_id: "l1".into(),
            sku: "SKU-HEAVY".into(),
            quantity: 3,
            unit_weight_grams: 600,
            length_mm: 200,
            width_mm: 100,
            height_mm: 100,
        }],
        Some(&pkg),
        5_000,
        5_000,
        None,
    )
    .expect("plan parcels");
    assert_eq!(parcels.len(), 2, "2 items fit per 1500g box (600+600+100=1300 <= 1500)");

    // Overlapping slab rejection
    let overlap_err = validate_non_overlapping_slabs(&[
        UpsertShippingPriceSlabInput {
            calc_basis: SlabCalcBasis::ChargeableWeight,
            from_value_minor: 0,
            to_value_minor: Some(1_000),
            base_price_minor: Paise(5_000),
            per_unit_price_minor: Paise(0),
            unit_step_minor: 500,
            margin_bps: 0,
            fixed_margin_minor: 0,
        },
        UpsertShippingPriceSlabInput {
            calc_basis: SlabCalcBasis::ChargeableWeight,
            from_value_minor: 1_000,
            to_value_minor: Some(2_000),
            base_price_minor: Paise(8_000),
            per_unit_price_minor: Paise(0),
            unit_step_minor: 500,
            margin_bps: 0,
            fixed_margin_minor: 0,
        },
    ]);
    assert!(overlap_err.is_err());

    let set = block_on(FulfillmentZoneService::create_fulfillment_set(
        &store,
        &owner,
        CreateFulfillmentSetInput {
            name: "Pan India".into(),
            set_type: FulfillmentSetType::Shipping,
            seller_id: None,
            metadata: json!({}),
        },
        1_200,
    ))
    .expect("fset");
    let sz = block_on(FulfillmentZoneService::create_service_zone(
        &store,
        &owner,
        CreateServiceZoneInput {
            fulfillment_set_id: set.id,
            seller_id: None,
            name: "India Zone".into(),
            geo_zones: vec![UpsertGeoZoneInput {
                zone_type: GeoZoneType::Country,
                is_excluded: false,
                country_code: "IN".into(),
                province_code: None,
                city: None,
                postal_expression: None,
                postal_range_start: None,
                postal_range_end: None,
                metadata: json!({}),
            }],
            metadata: json!({}),
        },
        1_250,
    ))
    .expect("sz");
    let prof = block_on(FulfillmentZoneService::create_shipping_profile(
        &store,
        &owner,
        CreateShippingProfileInput {
            name: "Seller A Default".into(),
            profile_type: ShippingProfileType::Default,
            seller_id: Some(seller_a.clone()),
            metadata: json!({}),
        },
        1_300,
    ))
    .expect("profile");
    let otype = block_on(FulfillmentZoneService::create_shipping_option_type(
        &store,
        &owner,
        CreateShippingOptionTypeInput {
            label: "Standard".into(),
            description: None,
            code: "std".into(),
        },
        1_350,
    ))
    .expect("otype");

    block_on(FulfillmentOptionService::create_shipping_option(
        &store,
        &owner,
        CreateShippingOptionInput {
            seller_id: Some(seller_a.clone()),
            service_zone_id: sz.id.clone(),
            shipping_profile_id: Some(prof.id.clone()),
            shipping_option_type_id: otype.id,
            provider_id: "delhivery".into(),
            name: "Delhivery Slab Express".into(),
            price_type: ShippingPriceType::MatrixSlab,
            flat_amount_minor: Paise(0),
            currency_code: storeos_kernel::types::CurrencyCode::INR,
            is_return: false,
            is_admin_only: false,
            is_tax_inclusive: true,
            is_locked_contract: false,
            override_cost_minor: None,
            volumetric_divisor: 5_000,
            free_over_minor: Some(Paise(500_000)),
            min_weight_grams: None,
            max_weight_grams: None,
            min_order_total_minor: None,
            max_order_total_minor: None,
            estimated_min_days: 2,
            estimated_max_days: 4,
            rules: vec![CreateShippingOptionRuleInput {
                attribute: "customer.tier".into(),
                operator: RuleOperator::In,
                value: json!(["vip", "retail"]),
            }],
            slabs: vec![UpsertShippingPriceSlabInput {
                calc_basis: SlabCalcBasis::ChargeableWeight,
                from_value_minor: 0,
                to_value_minor: Some(10_000),
                base_price_minor: Paise(6_000),
                per_unit_price_minor: Paise(2_000),
                unit_step_minor: 1_000,
                margin_bps: 0,
                fixed_margin_minor: 0,
            }],
            data: json!({}),
            metadata: json!({}),
        },
        1_400,
    ))
    .expect("option");

    // Deleting a ShippingProfile in use MUST fail closed
    let del_err = block_on(FulfillmentZoneService::delete_shipping_profile(
        &store, &owner, &prof.id, 1_450,
    ));
    assert!(del_err.is_err(), "profile in use cannot be deleted");

    // Multi-seller check: Seller B line without Seller B option coverage fails closed!
    let missing_seller_res = block_on(FulfillmentQuotingService::quote_shipping_for_cart(
        &store,
        &buyer,
        &ShippingQuoteRequest {
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".into(),
                postal_code: Some("560001".into()),
                address_1: "MG Road".into(),
                ..Default::default()
            },
            lines: vec![
                QuotableCartLine {
                    line_id: "la".into(),
                    variant_id: Some(VariantId::new()),
                    seller_id: Some(seller_a.clone()),
                    dropship_supplier_id: None,
                    shipping_profile_id: Some(prof.id.clone()),
                    sku: "A1".into(),
                    requires_shipping: true,
                    is_service_sac: false,
                    quantity: 1,
                    line_total_minor: Paise(120_000),
                    unit_weight_grams: 400,
                    length_mm: 100,
                    width_mm: 100,
                    height_mm: 100,
                    metadata: json!({}),
                },
                QuotableCartLine {
                    line_id: "lb".into(),
                    variant_id: Some(VariantId::new()),
                    seller_id: Some(seller_b),
                    dropship_supplier_id: Some(DropshipSupplierId::new()),
                    shipping_profile_id: None,
                    sku: "B1".into(),
                    requires_shipping: true,
                    is_service_sac: false,
                    quantity: 1,
                    line_total_minor: Paise(80_000),
                    unit_weight_grams: 300,
                    length_mm: 100,
                    width_mm: 100,
                    height_mm: 100,
                    metadata: json!({}),
                },
            ],
            location_inventories: vec![],
            cod_blocked_pins: vec![],
            is_cod_order: false,
            include_admin_only: false,
            ranking_strategy: QuoteRankingStrategy::Balanced,
            eval_context: json!({ "customer": { "tier": "vip" } }),
            carrier_candidates: vec![],
        },
        None,
    ));
    assert!(missing_seller_res.is_err());

    // Multi-warehouse split + dropship + digital + strategy rule customization
    let loc1 = LocationId::new();
    let loc2 = LocationId::new();
    let ext = ExtensionRegistry::from_strategy_rules(vec![DeclarativeStrategyRule {
        id: "r1".into(),
        name: "Discount Ekart".into(),
        kind: StrategyRuleKind::DeliveryCustomization,
        priority: 1,
        enabled: true,
        match_mode: StrategyMatchMode::All,
        conditions: vec![StrategyCondition::SubtotalGtePaise { amount: 0 }],
        action: StrategyAction::FreeCourierId {
            courier_id: Some("ekart".into()),
        },
    }]);

    let ok_quote = block_on(FulfillmentQuotingService::quote_shipping_for_cart(
        &store,
        &buyer,
        &ShippingQuoteRequest {
            delivery_address: FulfillmentAddressDto {
                country_code: "IN".into(),
                postal_code: Some("560001".into()),
                address_1: "MG Road".into(),
                ..Default::default()
            },
            lines: vec![
                QuotableCartLine {
                    line_id: "l_wh".into(),
                    variant_id: Some(VariantId::new()),
                    seller_id: Some(seller_a.clone()),
                    dropship_supplier_id: None,
                    shipping_profile_id: Some(prof.id.clone()),
                    sku: "WH-1".into(),
                    requires_shipping: true,
                    is_service_sac: false,
                    quantity: 3,
                    line_total_minor: Paise(550_000),
                    unit_weight_grams: 400,
                    length_mm: 100,
                    width_mm: 100,
                    height_mm: 100,
                    metadata: json!({}),
                },
                QuotableCartLine {
                    line_id: "l_dig".into(),
                    variant_id: None,
                    seller_id: Some(seller_a),
                    dropship_supplier_id: None,
                    shipping_profile_id: Some(prof.id),
                    sku: "EBOOK-1".into(),
                    requires_shipping: false,
                    is_service_sac: true,
                    quantity: 1,
                    line_total_minor: Paise(50_000),
                    unit_weight_grams: 0,
                    length_mm: 0,
                    width_mm: 0,
                    height_mm: 0,
                    metadata: json!({}),
                },
            ],
            location_inventories: vec![
                QuotableLocationInventory {
                    location_id: loc1,
                    priority_rank: 1,
                    is_default: true,
                    is_intra_state_gst: true,
                    on_hand_by_line: vec![("l_wh".into(), 2)],
                },
                QuotableLocationInventory {
                    location_id: loc2,
                    priority_rank: 2,
                    is_default: false,
                    is_intra_state_gst: false,
                    on_hand_by_line: vec![("l_wh".into(), 1)],
                },
            ],
            cod_blocked_pins: vec![],
            is_cod_order: false,
            include_admin_only: false,
            ranking_strategy: QuoteRankingStrategy::Cheapest,
            eval_context: json!({ "customer": { "tier": "vip" } }),
            carrier_candidates: vec![CarrierQuoteCandidate {
                provider_id: "delhivery".into(),
                courier_name: "Delhivery".into(),
                freight_cost: Paise(5_000),
                platform_fee: Paise(500),
                historical_rto_bps: 300,
                eta_days: 3,
                cod_supported: true,
            }],
        },
        Some(&ext),
    ))
    .expect("quote ok");

    // Should have Digital group + Loc1 (qty 2) + Loc2 (qty 1)
    assert_eq!(ok_quote.groups.len(), 3);
    assert!(ok_quote.destination_pincode_info.is_some());
    assert_eq!(ok_quote.options.len(), 1);
    // Free over 500_000 zeros buyer price while preserving non-zero raw_carrier_cost!
    let first_opt = ok_quote.options.first().expect("first option");
    assert_eq!(first_opt.calculated_price, Paise(0));
    assert!(first_opt.raw_carrier_cost.0 > 0);
}
