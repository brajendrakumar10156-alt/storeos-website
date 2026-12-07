//! D1/SQLite schema, CHECK constraint, partial unique index, security, and cross-module tests for `storeos-tax`.
#![allow(clippy::expect_used)]

use crate::migrations::{apply_migrations, ensure_system_tax_provider, DDL_STATEMENTS, MODULE_KEY};
use crate::models::{TaxProviderCapabilities, TaxProviderDto, TaxRegionDto};
use crate::models_gst::{
    GstMode, GstTreatment, TaxConfigDto, TaxGstinProfileDto, TaxIdentifierDto, TaxIdentifierKind,
    VerificationStatus,
};
use crate::repository::TaxRepository;
use crate::test_sqlite::RealSqliteStore;
use crate::validators::{
    mask_tax_identifier, validate_doc_number_rule46b, validate_gst_hsn_sac, validate_pincode_6,
    validate_provider_slug, validate_rate_ppm,
};
use futures::executor::block_on;
use serde_json::Map;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    reject_pci_or_bank_json, EngineError, GstInvoiceId, OrderId, ShopId, TaxGstinProfileId,
    TaxIdentifierId, TaxProviderConfigId, TaxRateId, TaxRateRuleId, TaxRegionId,
};

#[test]
fn migrations_are_idempotent_and_enforce_d1_and_domain_constraints() {
    let store = RealSqliteStore::new();
    let shop = ShopId::new();
    let now = 1_760_000_000_000_i64;

    block_on(apply_migrations(&store, now)).expect("first migration succeeds");
    block_on(apply_migrations(&store, now + 100)).expect("idempotent re-run succeeds");
    assert!(DDL_STATEMENTS.len() >= 16);
    assert_eq!(MODULE_KEY, "tax");

    let sys_prov = block_on(ensure_system_tax_provider(&store, &shop, now)).expect("seed tp_system");
    let sys_prov2 = block_on(ensure_system_tax_provider(&store, &shop, now + 1)).expect("idempotent tp_system");
    assert_eq!(sys_prov, sys_prov2);
    assert_eq!(store.count_rows("tax_providers", &shop), 1);

    let reg_in = TaxRegionId::new();
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO tax_regions (id, shop_id, country_code, province_code, parent_id, provider_id, default_combinable, default_tax_rate_ppm, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, 'IN', NULL, NULL, 'tp_system', 0, 0, '{}', 1, ?, ?, NULL)",
        vec![(&reg_in).into(), (&shop).into(), now.into(), now.into()],
    )]))
    .expect("insert country-level IN region");

    // Partial unique index stops duplicate active country-level row even with province_code NULL!
    let reg_in_dup = TaxRegionId::new();
    let dup_err = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO tax_regions (id, shop_id, country_code, province_code, parent_id, provider_id, default_combinable, default_tax_rate_ppm, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, 'IN', NULL, NULL, 'tp_system', 0, 0, '{}', 1, ?, ?, NULL)",
        vec![(&reg_in_dup).into(), (&shop).into(), now.into(), now.into()],
    )]));
    assert!(matches!(dup_err, Err(EngineError::Conflict { .. })));

    // Child region cannot carry a provider_id (`CK_tax_region_provider_top_level`).
    let child_bad = TaxRegionId::new();
    let ck_err = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO tax_regions (id, shop_id, country_code, province_code, parent_id, provider_id, default_combinable, default_tax_rate_ppm, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, 'IN', '27', ?, 'tp_system', 1, 0, '{}', 1, ?, ?, NULL)",
        vec![(&child_bad).into(), (&shop).into(), (&reg_in).into(), now.into(), now.into()],
    )]));
    assert!(matches!(ck_err, Err(EngineError::Conflict { .. })));

    // Soft-deleting parent 'IN' allows clean re-creation for 'IN'.
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "UPDATE tax_regions SET deleted_at_ms = ? WHERE shop_id = ? AND id = ?",
        vec![(now + 10).into(), (&shop).into(), (&reg_in).into()],
    )]))
    .expect("soft-delete country region");

    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO tax_regions (id, shop_id, country_code, province_code, parent_id, provider_id, default_combinable, default_tax_rate_ppm, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, 'IN', NULL, NULL, 'tp_system', 0, 0, '{}', 1, ?, ?, NULL)",
        vec![(&reg_in_dup).into(), (&shop).into(), now.into(), now.into()],
    )]))
    .expect("re-create country region after soft delete");

    // `idx_tax_rate_single_default` rejects two active defaults in the same region.
    let rate1 = TaxRateId::new();
    let rate2 = TaxRateId::new();
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO tax_rates (id, shop_id, tax_region_id, name, code, rate_ppm, cess_ppm, fixed_per_qty_minor, tax_scope, is_default, is_combinable, is_compound, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, 'GST 18%', 'GST18', 180000, 0, 0, 'ALL', 1, 0, 0, '{}', 1, ?, ?, NULL)",
        vec![(&rate1).into(), (&shop).into(), (&reg_in_dup).into(), now.into(), now.into()],
    )]))
    .expect("insert first default rate");

    let def_dup_err = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO tax_rates (id, shop_id, tax_region_id, name, code, rate_ppm, cess_ppm, fixed_per_qty_minor, tax_scope, is_default, is_combinable, is_compound, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, 'GST 12%', 'GST12', 120000, 0, 0, 'ALL', 1, 0, 0, '{}', 1, ?, ?, NULL)",
        vec![(&rate2).into(), (&shop).into(), (&reg_in_dup).into(), now.into(), now.into()],
    )]));
    assert!(matches!(def_dup_err, Err(EngineError::Conflict { .. })));

    // `idx_tax_rate_rule_unique` allows same reference_id across distinct `reference` types.
    let shared_ref = TaxProviderConfigId::new().to_string();
    let rule1 = TaxRateRuleId::new();
    let rule2 = TaxRateRuleId::new();
    block_on(store.exec_batch_atomic(vec![
        SqlStmt::new(
            "INSERT INTO tax_rate_rules (id, shop_id, tax_rate_id, reference, reference_id, metadata_json, created_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, 'product', ?, '{}', ?, NULL)",
            vec![(&rule1).into(), (&shop).into(), (&rate1).into(), shared_ref.clone().into(), now.into()],
        ),
        SqlStmt::new(
            "INSERT INTO tax_rate_rules (id, shop_id, tax_rate_id, reference, reference_id, metadata_json, created_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, 'product_type', ?, '{}', ?, NULL)",
            vec![(&rule2).into(), (&shop).into(), (&rate1).into(), shared_ref.into(), now.into()],
        ),
    ]))
    .expect("same reference_id allowed for distinct references");

    // `gst_invoices` allows re-issue for same order_id after previous invoice marked CANCELLED.
    let order = OrderId::new();
    let prof = TaxGstinProfileId::new();
    let inv1 = GstInvoiceId::new();
    let inv2 = GstInvoiceId::new();
    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO gst_invoices (id, shop_id, order_id, gstin_profile_id, seller_id, fiscal_year, invoice_number, document_kind, supply_type, gst_mode, gstr_section, is_reverse_charge, is_lut_wop, seller_gstin, seller_state_code, buyer_gstin, buyer_pan_number_masked, buyer_state_code, buyer_gst_category, seller_snapshot_json, buyer_snapshot_json, dispatch_snapshot_json, ship_snapshot_json, export_snapshot_json, taxable_minor, cgst_minor, sgst_minor, igst_minor, cess_minor, tcs_minor, tds_minor, round_off_minor, total_minor, requires_eway_bill, requires_einvoice, irn_status, hsn_summary_json, is_frozen, status, issued_at_ms)
         VALUES (?, ?, ?, ?, NULL, '2025-26', 'INV/25-26/0001', 'TAX_INVOICE', 'INTRASTATE_CGST_SGST', 'MRP_INCLUSIVE', 'B2CS', 0, 0, NULL, '27', NULL, NULL, '27', 'UNREGISTERED', '{}', '{}', NULL, NULL, NULL, 1000, 90, 90, 0, 0, 0, 0, 0, 1180, 0, 0, 'NOT_APPLICABLE', '[]', 1, 'CANCELLED', ?)",
        vec![(&inv1).into(), (&shop).into(), (&order).into(), (&prof).into(), now.into()],
    )]))
    .expect("insert cancelled invoice");

    block_on(store.exec_batch_atomic(vec![SqlStmt::new(
        "INSERT INTO gst_invoices (id, shop_id, order_id, gstin_profile_id, seller_id, fiscal_year, invoice_number, document_kind, supply_type, gst_mode, gstr_section, is_reverse_charge, is_lut_wop, seller_gstin, seller_state_code, buyer_gstin, buyer_pan_number_masked, buyer_state_code, buyer_gst_category, seller_snapshot_json, buyer_snapshot_json, dispatch_snapshot_json, ship_snapshot_json, export_snapshot_json, taxable_minor, cgst_minor, sgst_minor, igst_minor, cess_minor, tcs_minor, tds_minor, round_off_minor, total_minor, requires_eway_bill, requires_einvoice, irn_status, hsn_summary_json, is_frozen, status, issued_at_ms)
         VALUES (?, ?, ?, ?, NULL, '2025-26', 'INV/25-26/0002', 'TAX_INVOICE', 'INTRASTATE_CGST_SGST', 'MRP_INCLUSIVE', 'B2CS', 0, 0, NULL, '27', NULL, NULL, '27', 'UNREGISTERED', '{}', '{}', NULL, NULL, NULL, 1000, 90, 90, 0, 0, 0, 0, 0, 1180, 0, 0, 'NOT_APPLICABLE', '[]', 1, 'ISSUED', ?)",
        vec![(&inv2).into(), (&shop).into(), (&order).into(), (&prof).into(), now.into()],
    )]))
    .expect("re-issue invoice after cancellation");
    let _ = SqlValue::Null;
}

#[test]
fn validators_enforce_rule46b_hsn_sac_ppm_and_pci_safe_dtos() {
    assert_eq!(validate_doc_number_rule46b(" INV/25-26/001 ").expect("ok"), "INV/25-26/001");
    assert!(validate_doc_number_rule46b("INV/2025-26/00001").is_err()); // 17 chars > 16
    assert!(validate_doc_number_rule46b("INV@001").is_err());

    let hsn_goods = validate_gst_hsn_sac("610910").expect("6-digit hsn");
    assert_eq!(hsn_goods.code, "610910");
    assert!(!hsn_goods.is_service);

    let sac_srv = validate_gst_hsn_sac("998314").expect("6-digit sac");
    assert_eq!(sac_srv.code, "998314");
    assert!(sac_srv.is_service);

    assert!(validate_gst_hsn_sac("610").is_err());
    assert!(validate_gst_hsn_sac("61091").is_err());

    assert_eq!(validate_rate_ppm(88_750).expect("8.875%"), 88_750);
    assert!(validate_rate_ppm(-1).is_err());
    assert!(validate_rate_ppm(1_000_001).is_err());

    assert_eq!(validate_provider_slug("tp_custom:global_tax").expect("slug"), "tp_custom:global_tax");
    assert!(validate_provider_slug("../bad").is_err());
    assert_eq!(validate_pincode_6("400001").expect("pin"), "400001");
    assert!(validate_pincode_6("000001").is_err());

    assert_eq!(mask_tax_identifier("27ABCDE1234F1Z5"), "27***********Z5");

    let shop = ShopId::new();
    let cfg = TaxConfigDto {
        shop_id: shop.clone(),
        gst_mode: GstMode::MrpInclusive,
        composition_rate_ppm: 0,
        default_gstin_profile_id: None,
        seller_state_code: Some("27".to_string()),
        annual_turnover_minor: 0,
        eway_threshold_minor: 5_000_000,
        einvoice_turnover_threshold_minor: 5_000_000_000,
        require_verified_gstin: false,
        enable_tcs_tds: false,
        b2cl_threshold_minor: 10_000_000,
        rounding_mode: crate::models::RoundingMode::PerLine,
        cash_rounding_interval_minor: 0,
        shipping_tax_strategy: crate::models::ShippingTaxStrategy::HighestItemRate,
        fixed_shipping_tax_bps: 0,
        shipping_sac_code: "996812".to_string(),
        seller_upi_vpa: None,
        version: 1,
        updated_at_ms: 1_000,
    };
    let prof = TaxGstinProfileDto {
        id: TaxGstinProfileId::new(),
        shop_id: shop.clone(),
        seller_id: None,
        location_id: None,
        gstin: "27ABCDE1234F1Z5".to_string(),
        pan_number: "ABCDE1234F".to_string(),
        legal_name: "Demo Brand Pvt Ltd".to_string(),
        trade_name: None,
        address_line_1: "12 MG Road".to_string(),
        address_line_2: None,
        city: "Mumbai".to_string(),
        pincode: "400001".to_string(),
        state_code: "27".to_string(),
        lut_number: None,
        lut_valid_from_ms: None,
        lut_valid_to_ms: None,
        fiscal_year: "2025-26".to_string(),
        invoice_prefix: "INV".to_string(),
        credit_note_prefix: "CN".to_string(),
        next_invoice_seq: 1,
        next_cn_seq: 1,
        is_active: true,
        version: 1,
        updated_at_ms: 1_000,
    };
    let tid = TaxIdentifierDto {
        id: TaxIdentifierId::new(),
        shop_id: shop.clone(),
        owner_kind: crate::models_gst::IdentifierOwnerKind::Company,
        owner_id: "comp_1".to_string(),
        identifier_kind: TaxIdentifierKind::Gstin,
        value_masked: "27***********Z5".to_string(),
        country_code: "IN".to_string(),
        state_code: Some("27".to_string()),
        gst_category: GstTreatment::RegisteredRegular,
        verification_status: VerificationStatus::Verified,
        is_frozen: false,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
    };
    for val in [
        serde_json::to_value(&cfg).expect("cfg json"),
        serde_json::to_value(&prof).expect("prof json"),
        serde_json::to_value(&tid).expect("tid json"),
    ] {
        reject_pci_or_bank_json(&val).expect("no pan literal PCI false positive");
    }

    let prov_dto = TaxProviderDto {
        id: TaxProviderConfigId::new(),
        shop_id: shop.clone(),
        provider_id: "tp_system".to_string(),
        name: "System".to_string(),
        is_enabled: true,
        is_system: true,
        capabilities: TaxProviderCapabilities::default(),
        config_masked: Map::new(),
        has_credentials: false,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
    };
    assert!(!serde_json::to_string(&prov_dto).expect("prov json").contains("sealed_credentials"));
    let _ = TaxRegionDto {
        id: TaxRegionId::new(),
        shop_id: shop,
        country_code: "IN".to_string(),
        province_code: None,
        postal_pattern: None,
        postal_range_start: None,
        postal_range_end: None,
        parent_id: None,
        provider_id: Some("tp_system".to_string()),
        default_combinable: false,
        default_tax_rate_ppm: 0,
        metadata: Map::new(),
        created_by: None,
        version: 1,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        deleted_at_ms: None,
    };
}

#[test]
fn repository_handles_over_95_region_ids_in_d1_chunks() {
    let store = RealSqliteStore::new();
    let shop = ShopId::new();
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations ok");

    let reg = TaxRegionId::new();
    let rate = TaxRateId::new();
    block_on(store.exec_batch_atomic(vec![
        SqlStmt::new(
            "INSERT INTO tax_regions (id, shop_id, country_code, province_code, parent_id, provider_id, default_combinable, default_tax_rate_ppm, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, 'IN', NULL, NULL, 'tp_system', 0, 0, '{}', 1, ?, ?, NULL)",
            vec![(&reg).into(), (&shop).into(), now.into(), now.into()],
        ),
        SqlStmt::new(
            "INSERT INTO tax_rates (id, shop_id, tax_region_id, name, code, rate_ppm, cess_ppm, fixed_per_qty_minor, tax_scope, is_default, is_combinable, is_compound, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, 'GST 5%', 'GST5', 50000, 0, 0, 'ALL', 1, 0, 0, '{}', 1, ?, ?, NULL)",
            vec![(&rate).into(), (&shop).into(), (&reg).into(), now.into(), now.into()],
        ),
    ]))
    .expect("seed region & rate");

    let mut region_ids: Vec<TaxRegionId> = (0..110).map(|_| TaxRegionId::new()).collect();
    region_ids.push(reg);
    let loaded = block_on(TaxRepository::find_rates_by_region_ids(&store, &shop, &region_ids))
        .expect("chunked query succeeds");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.first().map(|r| r.rate_ppm), Some(50_000));
}
