//! Provider, Region/Rate/Rule CRUD, multi-provider TaxLine persistence, sealed TaxIdentifier,
//! TaxExemptionCertificate & SSRF/Tenant security tests (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::calculation_service::TaxCalculationService;
use crate::migrations::apply_migrations;
use crate::models::{
    ReplacementPolicy, TaxLineTargetKind, TaxRateRuleReference, TaxScope, TaxabilityReason,
};
use crate::models_gst::{
    ExemptionItemOverride, ExemptionStatus, GstTreatment, IdentifierOwnerKind, TaxIdentifierKind,
    VerificationStatus,
};
use crate::models_gst_inputs::{
    CreateTaxExemptionCertInput, ReviewTaxExemptionCertInput, UpsertTaxIdentifierInput,
};
use crate::models_inputs::{
    CreateTaxRateInput, CreateTaxRateRuleInput, CreateTaxRegionInput, ManualTaxLineInput,
    ProviderConfigInput, ShippingTaxableInput, TaxCalculationContext, TaxableLineInput,
    UpdateTaxRateInput, UpdateTaxRegionInput,
};
use crate::provider::{SansIoTaxHttpRequest, SystemTaxProvider, TaxProvider};
use crate::region_rate_service::TaxRegionRateService;
use crate::repository::TaxRepository;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use storeos_kernel::types::{CompanyId, CustomerId, EngineError, SecretString, ShopId};

fn test_master_key() -> SecretString {
    SecretString::new("0123456789abcdef0123456789abcdef")
}

#[test]
fn region_rate_rule_crud_cascade_delete_and_cross_tenant_guards() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop_a = ShopId::new();
    let shop_b = ShopId::new();
    let ctx_a = owner_ctx(shop_a.clone());
    let ctx_b = owner_ctx(shop_b.clone());
    let sf_a = storefront_ctx(shop_a.clone(), None);
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");

    // Storefront blocked from admin region creation
    let sf_err = block_on(TaxRegionRateService::create_tax_region(
        &store,
        &sink,
        &sf_a,
        CreateTaxRegionInput {
            country_code: "IN".to_string(),
            provider_id: Some("tp_system".to_string()),
            ..Default::default()
        },
        now,
    ));
    assert!(matches!(sf_err, Err(EngineError::Forbidden { .. })));

    let in_root = block_on(TaxRegionRateService::create_tax_region(
        &store,
        &sink,
        &ctx_a,
        CreateTaxRegionInput {
            country_code: "IN".to_string(),
            provider_id: Some("tp_system".to_string()),
            default_tax_rate_ppm: 180_000,
            ..Default::default()
        },
        now,
    ))
    .expect("create IN root");

    let mh_child = block_on(TaxRegionRateService::create_tax_region(
        &store,
        &sink,
        &ctx_a,
        CreateTaxRegionInput {
            country_code: "IN".to_string(),
            province_code: Some("IN-MH".to_string()),
            parent_id: Some(in_root.id.clone()),
            default_combinable: true,
            ..Default::default()
        },
        now + 1,
    ))
    .expect("create MH child");
    assert_eq!(mh_child.province_code.as_deref(), Some("27"));

    // Tenant B cannot update or attach rate to Tenant A region
    let cross_err = block_on(TaxRegionRateService::update_tax_region(
        &store,
        &sink,
        &ctx_b,
        &in_root.id,
        UpdateTaxRegionInput {
            expected_version: in_root.version,
            default_tax_rate_ppm: Some(50_000),
            ..Default::default()
        },
        now + 2,
    ));
    assert!(matches!(cross_err, Err(EngineError::NotFound { .. })));

    let rate = block_on(TaxRegionRateService::create_tax_rate(
        &store,
        &sink,
        &ctx_a,
        CreateTaxRateInput {
            tax_region_id: mh_child.id.clone(),
            name: "GST 12".to_string(),
            code: "GST12".to_string(),
            rate_ppm: 120_000,
            cess_ppm: 0,
            fixed_per_qty_minor: 0,
            tax_scope: TaxScope::Goods,
            is_default: true,
            is_combinable: false,
            is_compound: false,
            price_include_override: None,
            customer_group_id: None,
            effective_from_ms: None,
            expires_at_ms: None,
            metadata: Default::default(),
        },
        now + 3,
    ))
    .expect("create rate");

    let updated = block_on(TaxRegionRateService::update_tax_rate(
        &store,
        &sink,
        &ctx_a,
        &rate.id,
        UpdateTaxRateInput {
            expected_version: rate.version,
            rate_ppm: Some(50_000),
            ..Default::default()
        },
        now + 4,
    ))
    .expect("update rate");
    assert_eq!(updated.rate_ppm, 50_000);

    let rules = block_on(TaxRegionRateService::set_tax_rate_rules(
        &store,
        &sink,
        &ctx_a,
        &rate.id,
        vec![CreateTaxRateRuleInput {
            tax_rate_id: rate.id.clone(),
            reference: TaxRateRuleReference::HsnPrefix,
            reference_id: "6109".to_string(),
            metadata: Default::default(),
        }],
        now + 5,
    ))
    .expect("set rules");
    assert_eq!(rules.len(), 1);

    // Deleting root cascades soft-delete to MH child and rate
    block_on(TaxRegionRateService::delete_tax_region(&store, &sink, &ctx_a, &in_root.id, now + 6))
        .expect("cascade delete");
    assert_eq!(store.count_active_rows("tax_regions", &shop_a), 0);
    assert_eq!(store.count_active_rows("tax_rates", &shop_a), 0);
}

#[test]
fn multi_provider_tax_lines_ssrf_sealed_secrets_and_exemptions() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), Some(CustomerId::new()));
    let key = test_master_key();
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");

    // Provider secrets sealed + never echoed
    let prov = block_on(TaxRegionRateService::upsert_tax_provider_config(
        &store,
        &sink,
        &ctx,
        &key,
        ProviderConfigInput {
            provider_id: "tp_custom:duty".to_string(),
            name: "Landed Duty Engine".to_string(),
            is_enabled: true,
            capabilities: Default::default(),
            config_masked: Default::default(),
            raw_credentials_json: Some(r#"{"api_token":"super_secret_token_999"}"#.to_string()),
        },
        now,
    ))
    .expect("provider config");
    assert!(prov.has_credentials);
    assert!(!serde_json::to_string(&prov).expect("json").contains("super_secret_token_999"));

    // SSRF guard blocks metadata IP, HTTP & userinfo
    assert!(SansIoTaxHttpRequest::try_new("http://169.254.169.254/latest", "POST", "{}".into(), vec![]).is_err());
    assert!(SansIoTaxHttpRequest::try_new("https://user:pass@tax.example.com/calc", "POST", "{}".into(), vec![]).is_err());
    assert!(SansIoTaxHttpRequest::try_new("https://api.example.com/v1/tax", "POST", "{}".into(), vec![]).is_ok());

    // System provider capabilities + setup check
    let sys_prov = SystemTaxProvider;
    assert!(sys_prov.capabilities().supports_local_tax);
    assert!(block_on(sys_prov.validate_setup(&store, &shop)).is_ok());

    // Seed US region & default 8% rate
    let us_reg = block_on(TaxRegionRateService::create_tax_region(
        &store,
        &sink,
        &ctx,
        CreateTaxRegionInput {
            country_code: "US".to_string(),
            provider_id: Some("tp_system".to_string()),
            default_tax_rate_ppm: 80_000,
            ..Default::default()
        },
        now + 1,
    ))
    .expect("us region");
    assert_eq!(us_reg.country_code, "US");

    // Storefront blocked from applying manual tax line
    let manual_in = ManualTaxLineInput {
        target_kind: TaxLineTargetKind::Fee,
        target_id: "duty_1".to_string(),
        code: "IMPORT_DUTY".to_string(),
        description: Some("Customs Duty".to_string()),
        rate_ppm: 50_000,
        amount_minor: 5_000,
        is_inclusive: false,
        taxability_reason: TaxabilityReason::StandardRated,
    };
    assert!(matches!(
        block_on(TaxCalculationService::apply_manual_tax_lines(
            &store,
            &sink,
            &sf,
            "cart_99",
            "US",
            None,
            "tp_custom:duty",
            vec![manual_in.clone()],
            now + 2,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    block_on(TaxCalculationService::apply_manual_tax_lines(
        &store,
        &sink,
        &ctx,
        "cart_99",
        "US",
        None,
        "tp_custom:duty",
        vec![manual_in],
        now + 2,
    ))
    .expect("admin applies custom duty line");

    // Storefront syncs cart taxes via tp_system -> preserves tp_custom:duty manual line!
    let calc_ctx = TaxCalculationContext {
        shop_id: shop.clone(),
        order_or_cart_id: "cart_99".to_string(),
        country_code: "US".to_string(),
        province_code: None,
        postal_code: None,
        customer_id: None,
        company_id: None,
        customer_group_id: None,
        currency_decimal_digits: 2,
        automatic_taxes: true,
        force_tax_calculation: false,
        region_is_tax_inclusive: false,
        india_gst_mode: None,
        rounding_mode: Default::default(),
        cash_rounding_interval_minor: 0,
        shipping_strategy: Default::default(),
        order_discount_minor: 0,
        is_buyer_exempt: false,
        active_exemption_certs: vec![],
        tax_date_ms: now + 3,
    };
    let line = TaxableLineInput {
        line_id: "li_1".to_string(),
        product_id: None,
        product_type_id: None,
        category_ids: vec![],
        collection_ids: vec![],
        tag_ids: vec![],
        hsn_code: None,
        is_service: false,
        is_giftcard: false,
        is_discountable: true,
        quantity: 1,
        unit_price_minor: 100_000,
        line_discount_minor: 0,
        pref_is_tax_inclusive: None,
    };
    let ship = ShippingTaxableInput {
        shipping_method_id: "sm_1".to_string(),
        shipping_option_id: None,
        amount_minor: 0,
        pref_is_tax_inclusive: None,
    };
    let out = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store,
        &sink,
        &sf,
        &calc_ctx,
        std::slice::from_ref(&line),
        std::slice::from_ref(&ship),
        ReplacementPolicy::Replace,
        now + 3,
    ))
    .expect("calculate ok");
    assert_eq!(out.tax_total_minor, 8_000);

    let persisted = block_on(TaxRepository::list_tax_lines_for_document(&store, &shop, "cart_99"))
        .expect("list persisted");
    assert_eq!(persisted.len(), 2); // 1 tp_custom:duty + 1 tp_system!

    // automatic_taxes=false preserves existing manual lines untouched
    let mut no_auto = calc_ctx.clone();
    no_auto.automatic_taxes = false;
    let skip_out = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store, &sink, &sf, &no_auto, std::slice::from_ref(&line), std::slice::from_ref(&ship), ReplacementPolicy::Replace, now + 3,
    )).expect("skip automatic");
    assert!(skip_out.preserve_existing_manual_only);
    assert_eq!(block_on(TaxRepository::list_tax_lines_for_document(&store, &shop, "cart_99")).expect("persisted").len(), 2);

    // Freeze at order completion blocks further automatic overwrite
    block_on(TaxCalculationService::freeze_order_tax_lines(&store, &ctx, "cart_99", now + 4))
        .expect("freeze ok");
    let frozen_err = block_on(TaxCalculationService::calculate_and_sync_tax_lines(
        &store, &sink, &sf, &calc_ctx, &[line], &[ship], ReplacementPolicy::Replace, now + 4,
    ));
    assert!(matches!(frozen_err, Err(EngineError::InvalidStateTransition { .. })));

    // Encrypted TaxIdentifier precedence CartOverride > Company > Customer
    let comp_id = CompanyId::new();
    let cust_id = CustomerId::new();
    block_on(TaxCalculationService::upsert_tax_identifier(
        &store,
        &sink,
        &ctx,
        &key,
        UpsertTaxIdentifierInput {
            owner_kind: IdentifierOwnerKind::Customer,
            owner_id: cust_id.to_string(),
            identifier_kind: TaxIdentifierKind::Gstin,
            raw_value: "27ABCDE1234F1Z0".to_string(),
            country_code: "IN".to_string(),
            state_code: Some("27".to_string()),
            gst_category: GstTreatment::RegisteredRegular,
            verification_status: VerificationStatus::Unverified,
        },
        now + 5,
    ))
    .expect("customer tax id");
    block_on(TaxCalculationService::upsert_tax_identifier(
        &store,
        &sink,
        &ctx,
        &key,
        UpsertTaxIdentifierInput {
            owner_kind: IdentifierOwnerKind::Company,
            owner_id: comp_id.to_string(),
            identifier_kind: TaxIdentifierKind::Gstin,
            raw_value: "29ABCDE1234F1ZW".to_string(),
            country_code: "IN".to_string(),
            state_code: Some("29".to_string()),
            gst_category: GstTreatment::RegisteredRegular,
            verification_status: VerificationStatus::Verified,
        },
        now + 6,
    ))
    .expect("company tax id");

    let resolved = block_on(TaxCalculationService::resolve_tax_identifier(
        &store,
        &ctx,
        &key,
        None,
        Some(&comp_id),
        Some(&cust_id),
        TaxIdentifierKind::Gstin,
    ))
    .expect("resolve ok")
    .expect("found");
    assert_eq!(resolved.dto.state_code.as_deref(), Some("29"));
    assert_eq!(resolved.unsealed_value, "29ABCDE1234F1ZW");

    // Storefront blocked from unsealing TaxIdentifier
    assert!(matches!(
        block_on(TaxCalculationService::resolve_tax_identifier(
            &store, &sf, &key, None, Some(&comp_id), Some(&cust_id), TaxIdentifierKind::Gstin
        )),
        Err(EngineError::Forbidden { .. })
    ));

    // Exemption cert creation + admin review
    let cert = block_on(TaxCalculationService::create_tax_exemption_cert(
        &store,
        &sink,
        &ctx,
        CreateTaxExemptionCertInput {
            customer_id: None,
            company_id: Some(comp_id),
            country_code: "IN".to_string(),
            state_code: None,
            reason_code: "sez".to_string(),
            certificate_number: "SEZ-2025".to_string(),
            valid_from_ms: now,
            expires_at_ms: Some(now + 100_000),
            item_overrides: vec![ExemptionItemOverride {
                item_id: "li_1".to_string(),
                is_exempt: true,
                reason_code: "SEZ".to_string(),
            }],
        },
        now + 7,
    ))
    .expect("cert created");
    let verified = block_on(TaxCalculationService::review_tax_exemption_cert(
        &store,
        &sink,
        &ctx,
        ReviewTaxExemptionCertInput {
            cert_id: cert.id,
            expected_version: cert.version,
            status: ExemptionStatus::Verified,
        },
        now + 8,
    ))
    .expect("verified cert");
    assert_eq!(verified.status, ExemptionStatus::Verified);
}
