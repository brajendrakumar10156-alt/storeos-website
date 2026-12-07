//! Specificity vs Priority vs Exclusive B2B agreements, `Override` vs `Sale` `original_price`,
//! independent tax inclusivity, multi-seller `offer_id` isolation, monotonic volume ladders,
//! EU Omnibus 30d history (1P only), OCC update, single atomic batch, and cascade soft-delete.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreatePriceListInput, CreatePriceListRuleInput, CreatePriceSetInput, UpdatePriceListInput,
    UpsertPricePreferenceInput, UpsertPriceRuleInput,
};
use crate::models::{
    PriceListStatus, PriceListType, PriceRuleOperator, RulePrecedenceMode,
};
use crate::test_sqlite::{
    base_eval_ctx, make_fixed_price_in, owner_ctx, RealSqliteStore, RecordingEventSink,
};
use crate::PricingService;
use futures::executor::block_on;
use storeos_kernel::types::{CompanyId, CurrencyCode, ProductId, RegionId, SellerId, ShopId, VariantId};

#[test]
fn sale_vs_override_precedence_and_independent_tax_inclusivity() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let now = 1_700_000_000_000;
        PricingService::apply_migrations(&store, now).await.expect("mig");

        let reg_eu = RegionId::new();
        // Currency pref INR = tax exclusive, Region preference EU = tax inclusive
        PricingService::upsert_price_preference(
            &store,
            &sink,
            &ctx,
            UpsertPricePreferenceInput {
                attribute: "region_id".to_string(),
                value: Some(reg_eu.as_str().to_string()),
                is_tax_inclusive: true,
                default_tax_bps: 1800,
            },
            now,
        )
        .await
        .expect("reg pref");

        let prod_id = ProductId::new();
        let ps = PricingService::create_price_set(
            &store,
            &sink,
            &ctx,
            CreatePriceSetInput {
                variant_id: VariantId::new(),
                title: Some("Sneaker".to_string()),
                metadata: Default::default(),
                prices: vec![make_fixed_price_in(CurrencyCode::INR, "2000.00")],
            },
            now,
        )
        .await
        .expect("ps");

        let sale_list = PricingService::create_price_list(
            &store,
            &sink,
            &ctx,
            CreatePriceListInput {
                title: "Diwali Flash Sale".to_string(),
                description: "25% off scoped".to_string(),
                list_type: PriceListType::Sale,
                status: PriceListStatus::Active,
                precedence_priority: 10,
                merge_allowed: true,
                starts_at_ms: Some(now - 10_000),
                ends_at_ms: Some(now + 100_000),
                rules: vec![CreatePriceListRuleInput {
                    attribute: "region_id".to_string(),
                    values: vec![reg_eu.as_str().to_string()],
                }],
                product_ids: vec![prod_id.clone()],
                metadata: Default::default(),
            },
            now,
        )
        .await
        .expect("sale list");

        let mut sale_price = make_fixed_price_in(CurrencyCode::INR, "1500.00");
        sale_price.price_list_id = Some(sale_list.id.clone());
        sale_price.rules = vec![UpsertPriceRuleInput {
            attribute: "region_id".to_string(),
            value: reg_eu.as_str().to_string(),
            operator: PriceRuleOperator::Eq,
            priority: 5,
        }];
        PricingService::batch_upsert_price_list_prices(
            &store,
            &sink,
            &ctx,
            &sale_list.id,
            vec![(ps.price_set.id.clone(), sale_price)],
            now + 1,
        )
        .await
        .expect("batch upsert");

        let mut eval = base_eval_ctx(CurrencyCode::INR, 1);
        eval.region_id = Some(reg_eu);
        eval.product_id = Some(prod_id.clone());

        let quotes = PricingService::calculate_prices(
            &store,
            &ctx,
            vec![ps.price_set.id.clone()],
            &eval,
            None,
            None,
            now + 5,
        )
        .await
        .expect("calc");
        let q = quotes.first().expect("quote");
        assert!(q.is_calculated_price_price_list);
        assert_eq!(q.calculated_unit_minor, 150_000);
        assert_eq!(q.original_unit_minor, Some(200_000));
        assert_eq!(q.savings_minor, 50_000);
        assert!(q.is_calculated_price_tax_inclusive);
        assert!(!q.is_original_price_tax_inclusive);

        // Switch list type to OVERRIDE -> original_unit_minor equals calculated_unit_minor
        PricingService::update_price_list(
            &store,
            &sink,
            &ctx,
            UpdatePriceListInput {
                price_list_id: sale_list.id.clone(),
                expected_version: sale_list.version,
                title: None,
                description: None,
                list_type: Some(PriceListType::Override),
                status: None,
                precedence_priority: None,
                merge_allowed: None,
                starts_at_ms: None,
                ends_at_ms: None,
                rules: None,
                product_ids: None,
                metadata: None,
            },
            now + 10,
        )
        .await
        .expect("override");

        let quotes_ovr = PricingService::calculate_prices(
            &store,
            &ctx,
            vec![ps.price_set.id.clone()],
            &eval,
            None,
            None,
            now + 20,
        )
        .await
        .expect("calc ovr");
        let ovr = quotes_ovr.first().expect("ovr quote");
        assert_eq!(ovr.original_unit_minor, Some(150_000));
        assert_eq!(ovr.savings_minor, 0);

        // Cascade soft-delete cleans price_lists, price_list_rules, price_list_products, prices, price_rules
        PricingService::soft_delete_price_list(&store, &sink, &ctx, &sale_list.id, now + 30)
            .await
            .expect("cascade delete");
        assert_eq!(store.count_active_rows("price_lists", &shop), 0);
        assert_eq!(store.count_active_rows("price_list_rules", &shop), 0);
        assert_eq!(store.count_rows("price_list_products", &shop), 0);
        assert_eq!(store.count_active_rows("price_rules", &shop), 0);
        assert_eq!(store.count_active_rows("prices", &shop), 1); // only base row remains!
    });
}

#[test]
fn exclusive_b2b_agreement_offer_isolation_volume_ladder_and_omnibus_history() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let now = 1_700_100_000_000;
        PricingService::apply_migrations(&store, now).await.expect("mig");

        // Reject unscoped blanket SALE list (assortment guard)
        assert!(PricingService::create_price_list(
            &store,
            &sink,
            &ctx,
            CreatePriceListInput {
                title: "Blanket Risky Sale".to_string(),
                description: "".to_string(),
                list_type: PriceListType::Sale,
                status: PriceListStatus::Active,
                precedence_priority: 0,
                merge_allowed: true,
                starts_at_ms: None,
                ends_at_ms: None,
                rules: Vec::new(),
                product_ids: Vec::new(),
                metadata: Default::default(),
            },
            now,
        )
        .await
        .is_err());

        // Create PriceSet with 1P base tiers + 3P seller offer isolated price
        let seller_b = SellerId::new();
        let mut base_tier1 = make_fixed_price_in(CurrencyCode::INR, "1000.00");
        base_tier1.min_quantity = 1;
        base_tier1.max_quantity = Some(9);
        let mut base_tier2 = make_fixed_price_in(CurrencyCode::INR, "850.00");
        base_tier2.min_quantity = 10;

        let mut seller_offer = make_fixed_price_in(CurrencyCode::INR, "700.00");
        seller_offer.seller_id = Some(seller_b);
        seller_offer.rules = vec![UpsertPriceRuleInput {
            attribute: "offer_id".to_string(),
            value: "offer_b_700".to_string(),
            operator: PriceRuleOperator::Eq,
            priority: 10,
        }];

        let ps = PricingService::create_price_set(
            &store,
            &sink,
            &ctx,
            CreatePriceSetInput {
                variant_id: VariantId::new(),
                title: Some("B2B Router".to_string()),
                metadata: Default::default(),
                prices: vec![base_tier1, base_tier2, seller_offer],
            },
            now,
        )
        .await
        .expect("ps");

        // OCC update raises 1P base tier1 from 1000 to 1200 -> Omnibus 30d lowest stays 850.00 (excludes 3P 700.00!)
        let tier1_dto = ps
            .prices
            .iter()
            .find(|p| p.min_quantity == 1 && p.seller_id.is_none())
            .expect("tier1");
        let mut bump = make_fixed_price_in(CurrencyCode::INR, "1200.00");
        bump.id = Some(tier1_dto.id.clone());
        bump.expected_version = Some(tier1_dto.version);
        bump.min_quantity = 1;
        bump.max_quantity = Some(9);
        PricingService::upsert_prices(&store, &sink, &ctx, &ps.price_set.id, vec![bump], now + 10)
            .await
            .expect("occ bump");

        // Non-monotonic tier attempt (qty>=20 more expensive than tier2 850) must FAIL
        let mut bad_tier3 = make_fixed_price_in(CurrencyCode::INR, "900.00");
        bad_tier3.min_quantity = 20;
        assert!(PricingService::upsert_prices(
            &store,
            &sink,
            &ctx,
            &ps.price_set.id,
            vec![bad_tier3],
            now + 20,
        )
        .await
        .is_err());

        // Exclusive B2B agreement with merge_allowed=false wins under ExclusiveAgreement
        let company = CompanyId::new();
        let b2b_list = PricingService::create_price_list(
            &store,
            &sink,
            &ctx,
            CreatePriceListInput {
                title: "Acme Corp Contract".to_string(),
                description: "Fixed contract pricing".to_string(),
                list_type: PriceListType::B2bAgreement,
                status: PriceListStatus::Active,
                precedence_priority: 100,
                merge_allowed: false,
                starts_at_ms: None,
                ends_at_ms: None,
                rules: vec![CreatePriceListRuleInput {
                    attribute: "company_id".to_string(),
                    values: vec![company.as_str().to_string()],
                }],
                product_ids: Vec::new(),
                metadata: Default::default(),
            },
            now + 30,
        )
        .await
        .expect("b2b list");

        let mut contract_price = make_fixed_price_in(CurrencyCode::INR, "950.00");
        contract_price.price_list_id = Some(b2b_list.id.clone());
        PricingService::batch_upsert_price_list_prices(
            &store,
            &sink,
            &ctx,
            &b2b_list.id,
            vec![(ps.price_set.id.clone(), contract_price)],
            now + 40,
        )
        .await
        .expect("b2b price");

        // Retail buyer (no offer_id) gets tier1 1200 (not 3P 700!), Omnibus prior_30d_lowest = 85000
        let retail_q = PricingService::calculate_prices(
            &store,
            &ctx,
            vec![ps.price_set.id.clone()],
            &base_eval_ctx(CurrencyCode::INR, 1),
            None,
            None,
            now + 50,
        )
        .await
        .expect("retail calc");
        let rq = retail_q.first().expect("rq");
        assert_eq!(rq.calculated_unit_minor, 120_000);
        assert_eq!(rq.prior_30d_lowest_minor, Some(85_000));

        // B2B buyer with qty 12 gets exclusive 950 (does NOT drop to open-market tier2 850 when exclusive)
        let mut b2b_eval = base_eval_ctx(CurrencyCode::INR, 12);
        b2b_eval.company_id = Some(company);
        b2b_eval.precedence_mode = RulePrecedenceMode::ExclusiveAgreement;
        let b2b_q = PricingService::calculate_prices(
            &store,
            &ctx,
            vec![ps.price_set.id.clone()],
            &b2b_eval,
            None,
            None,
            now + 60,
        )
        .await
        .expect("b2b calc");
        assert_eq!(b2b_q.first().expect("bq").calculated_unit_minor, 95_000);

        // Multi-seller offer_id explicitly requested resolves 3P 700.00 cleanly
        let mut offer_eval = base_eval_ctx(CurrencyCode::INR, 1);
        offer_eval.offer_id = Some("offer_b_700".to_string());
        let offer_q = PricingService::calculate_prices(
            &store,
            &ctx,
            vec![ps.price_set.id.clone()],
            &offer_eval,
            None,
            None,
            now + 70,
        )
        .await
        .expect("offer calc");
        assert_eq!(offer_q.first().expect("oq").calculated_unit_minor, 70_000);
    });
}
