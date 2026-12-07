//! Security, HMAC quote tampering & expiry, `AuthFlow::Client` price-tampering rejection,
//! RBAC `cost_minor`/`margin_minor` redaction (`to_filtered_json` + Excel `.xlsx`), & tenant isolation.
#![allow(clippy::expect_used)]

use crate::inputs::CreatePriceSetInput;
use crate::test_sqlite::{
    base_eval_ctx, make_fixed_price_in, owner_ctx, staff_read_only_ctx, storefront_ctx,
    RealSqliteStore, RecordingEventSink,
};
use crate::PricingService;
use futures::executor::block_on;
use storeos_kernel::types::{
    Actor, CurrencyCode, RequestContext, RiderId, ShopId, SubscriptionState, VariantId,
};

#[test]
fn hmac_quote_seal_anti_tampering_rbac_cost_redaction_xlsx_and_tenant_isolation() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop_a = ShopId::new();
        let shop_b = ShopId::new();
        let owner_a = owner_ctx(shop_a.clone());
        let staff_ro = staff_read_only_ctx(shop_a.clone());
        let storefront_a = storefront_ctx(shop_a.clone());
        let owner_b = owner_ctx(shop_b.clone());
        let now = 1_700_200_000_000;
        let quote_secret = b"storeos-test-quote-hmac-secret-32b";

        PricingService::apply_migrations(&store, now).await.expect("mig");

        let variant_a = VariantId::new();
        let mut p_in = make_fixed_price_in(CurrencyCode::INR, "1499.00");
        p_in.cost_minor = Some(80_000);
        p_in.min_margin_minor = Some(15_000);

        let ps = PricingService::create_price_set(
            &store,
            &sink,
            &owner_a,
            CreatePriceSetInput {
                variant_id: variant_a.clone(),
                title: Some("=SUM(1,2) Safe Title".to_string()),
                metadata: Default::default(),
                prices: vec![p_in],
            },
            now,
        )
        .await
        .expect("ps");

        // Storefront receives HMAC-sealed authoritative quote & REDACTED cost/margin
        let eval = base_eval_ctx(CurrencyCode::INR, 2);
        let sf_quote = PricingService::resolve_authoritative_variant_price(
            &store,
            &storefront_a,
            &variant_a,
            &eval,
            None,
            Some(quote_secret),
            Some(149_900),
            now,
        )
        .await
        .expect("storefront quote");
        assert_eq!(sf_quote.calculated_unit_minor, 149_900);
        assert_eq!(sf_quote.line_total_minor, 299_800);
        assert!(sf_quote.cost_minor.is_none());
        assert!(sf_quote.margin_minor.is_none());
        assert!(sf_quote.quote_hmac.is_some());

        // HMAC verifies validly within TTL, fails on tamper, fails after expiry
        PricingService::verify_quote_hmac(quote_secret, &storefront_a, &sf_quote, now + 5_000)
            .expect("valid hmac");
        let mut tampered = sf_quote.clone();
        tampered.calculated_unit_minor = 100;
        assert!(
            PricingService::verify_quote_hmac(quote_secret, &storefront_a, &tampered, now + 5_000)
                .is_err()
        );
        let mut variant_spliced = sf_quote.clone();
        variant_spliced.variant_id = VariantId::new();
        assert!(
            PricingService::verify_quote_hmac(
                quote_secret,
                &storefront_a,
                &variant_spliced,
                now + 5_000
            )
            .is_err()
        );
        assert!(
            PricingService::verify_quote_hmac(
                quote_secret,
                &storefront_a,
                &sf_quote,
                now + 20 * 60 * 1000
            )
            .is_err()
        );

        // Client tampering attempt on resolve_authoritative_variant_price is rejected fail-closed
        assert!(PricingService::resolve_authoritative_variant_price(
            &store,
            &storefront_a,
            &variant_a,
            &eval,
            None,
            Some(quote_secret),
            Some(100),
            now,
        )
        .await
        .is_err());

        // Storefront & read-only staff cannot mutate prices
        assert!(PricingService::upsert_prices(
            &store,
            &sink,
            &storefront_a,
            &ps.price_set.id,
            vec![make_fixed_price_in(CurrencyCode::INR, "10.00")],
            now,
        )
        .await
        .is_err());
        assert!(PricingService::upsert_prices(
            &store,
            &sink,
            &staff_ro,
            &ps.price_set.id,
            vec![make_fixed_price_in(CurrencyCode::INR, "10.00")],
            now,
        )
        .await
        .is_err());

        // Owner sees cost & margin directly, AND to_filtered_json strips them for read-only staff
        let owner_q = PricingService::resolve_authoritative_variant_price(
            &store,
            &owner_a,
            &variant_a,
            &eval,
            None,
            None,
            None,
            now,
        )
        .await
        .expect("owner quote");
        assert_eq!(owner_q.cost_minor, Some(80_000));
        assert_eq!(owner_q.margin_minor, Some(69_900));

        let filtered_staff_json =
            PricingService::to_filtered_json(&staff_ro, &ps).expect("filter json");
        let serialized_staff = filtered_staff_json.to_string();
        assert!(!serialized_staff.contains("cost_minor"));
        assert!(!serialized_staff.contains("min_margin_minor"));

        // XLSX exports produce valid ZIP (`PK`) headers for both owner and restricted staff
        let xlsx_owner =
            PricingService::export_price_sheet_xlsx(&owner_a, std::slice::from_ref(&ps))
                .expect("xlsx owner");
        let xlsx_staff =
            PricingService::export_price_sheet_xlsx(&staff_ro, std::slice::from_ref(&ps))
                .expect("xlsx staff");
        assert!(xlsx_owner.starts_with(b"PK"));
        assert!(xlsx_staff.starts_with(b"PK"));
        assert!(xlsx_staff.len() < xlsx_owner.len());

        // Cross-tenant shop_b cannot read or tamper with shop_a's PriceSet
        assert!(PricingService::retrieve_price_set(&store, &owner_b, &ps.price_set.id)
            .await
            .is_err());

        // Actor::Rider fails closed on cost/margin visibility and cannot mutate prices
        let rider_actor = Actor::Rider {
            rider_id: RiderId::new(),
            shop_id: shop_a.clone(),
            user_id: None,
            permissions: vec!["*:*".to_string()],
        };
        assert!(!crate::calculator::can_view_cost_and_margin(&rider_actor));
        let rider_ctx = RequestContext::try_new(
            shop_a,
            rider_actor,
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("rider ctx");
        let rider_filtered =
            PricingService::to_filtered_json(&rider_ctx, &ps).expect("rider filtered json");
        let rider_str = rider_filtered.to_string();
        assert!(!rider_str.contains("cost_minor"));
        assert!(!rider_str.contains("min_margin_minor"));
        assert!(PricingService::upsert_prices(
            &store,
            &sink,
            &rider_ctx,
            &ps.price_set.id,
            vec![make_fixed_price_in(CurrencyCode::INR, "10.00")],
            now,
        )
        .await
        .is_err());
    });
}
