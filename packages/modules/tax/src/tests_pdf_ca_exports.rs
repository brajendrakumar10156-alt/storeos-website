//! Pure-Rust A4 & 80mm PDF, Multi-Sheet `.xlsx` CA Monthly Pack, CSV Formula Injection
//! Neutralization, Tally XML & Signed Negative-Month GSTR-3B tests (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::migrations::apply_migrations;
use crate::models::{RoundingMode, ShippingTaxStrategy};
use crate::models_gst::{
    AdjustmentKind, GstMode, GstTreatment, NoteKind, PartyAddressSnapshot,
};
use crate::models_gst_inputs::{
    GenerateGstInvoiceInput, GstInvoiceLineInput, IssueCreditOrDebitNoteInput, SaveTaxConfigInput,
    UpsertGstinProfileInput,
};
use crate::service::TaxService;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use storeos_kernel::types::{EngineError, OrderId, ShopId};

fn party_named(name: &str, gstin: Option<&str>) -> PartyAddressSnapshot {
    PartyAddressSnapshot {
        legal_name: name.to_string(), trade_name: None, gstin: gstin.map(str::to_string),
        state_code: "27".to_string(), address_line_1: "14 Marine Lines".to_string(),
        address_line_2: None, city: "Mumbai".to_string(), pincode: "400020".to_string(),
        country_code: "IN".to_string(),
    }
}

#[test]
fn pdf_a4_80mm_multi_sheet_xlsx_formula_safe_and_negative_gstr3b() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);
    let now = 1_760_000_000_000_i64; // 2025-10-09 IST -> period "202510"
    block_on(apply_migrations(&store, now)).expect("migrations");

    let prof = block_on(TaxService::upsert_gstin_profile(
        &store, &sink, &ctx,
        UpsertGstinProfileInput {
            seller_id: None, location_id: None, gstin: "27ABCDE1234F1Z0".to_string(),
            legal_name: "Acme Commerce & Exports Pvt Ltd".to_string(), trade_name: None,
            address_line_1: "Plot 9 MIDC".to_string(), address_line_2: None,
            city: "Mumbai".to_string(), pincode: "400001".to_string(),
            lut_number: None, lut_valid_from_ms: None, lut_valid_to_ms: None,
            fiscal_year: "2025-26".to_string(), invoice_prefix: "INV".to_string(),
            credit_note_prefix: "CN".to_string(),
        },
        now,
    )).expect("prof");

    block_on(TaxService::save_tax_config(
        &store, &sink, &ctx,
        SaveTaxConfigInput {
            gst_mode: GstMode::ExclusiveB2B, composition_rate_ppm: 0,
            default_gstin_profile_id: Some(prof.id.clone()), seller_state_code: Some("27".to_string()),
            annual_turnover_minor: 6_000_000_000, eway_threshold_minor: 5_000_000,
            einvoice_turnover_threshold_minor: 5_000_000_000, require_verified_gstin: false,
            enable_tcs_tds: false, b2cl_threshold_minor: 10_000_000, rounding_mode: RoundingMode::PerLine,
            cash_rounding_interval_minor: 0, shipping_tax_strategy: ShippingTaxStrategy::HighestItemRate,
            fixed_shipping_tax_bps: 0, shipping_sac_code: "996812".to_string(),
            seller_upi_vpa: Some("acme@okaxis".to_string()),
        },
        now,
    )).expect("cfg");

    // Create invoice in "202510" with formula-injection buyer name & XML chars (&)
    let (inv, lines) = block_on(TaxService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof.id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "27".to_string(), buyer_gstin: Some("27AABCU9603R1ZN".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: party_named("=CMD('calc') & Co", Some("27AABCU9603R1ZN")),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![GstInvoiceLineInput {
                source_line_id: "l1".to_string(), sku: "SKU-1".to_string(), title: "Industrial Valve".to_string(),
                hsn_code: "848180".to_string(), uqc: "NOS".to_string(), qty: 2,
                unit_price_minor: 50_000, discount_minor: 0, gst_rate_ppm: 180_000, cess_ppm: 0,
                is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
            }],
            shipping_charge_minor: 0, is_paid: false,
        },
        now + 10,
    )).expect("inv in oct 2025");

    // 1. A4 & 80mm PDF rendering (%PDF-1.4 magic + dynamic titles + UPI)
    let a4 = TaxService::render_a4_gst_invoice_pdf(&ctx, &inv, &lines, "ORIGINAL FOR RECIPIENT").expect("a4 pdf");
    assert!(a4.starts_with(b"%PDF-1."));
    let a4_ascii = String::from_utf8_lossy(&a4);
    assert!(a4_ascii.contains("TAX INVOICE"));
    assert!(a4_ascii.contains("ORIGINAL FOR RECIPIENT"));
    assert!(a4_ascii.contains("upi://pay?pa=acme@okaxis"));

    let pos80 = TaxService::render_thermal_80mm_pos_pdf(&ctx, &inv, &lines).expect("80mm pdf");
    assert!(pos80.starts_with(b"%PDF-1."));

    // Storefront blocked from rendering other tenant or CA pack
    assert!(matches!(
        block_on(TaxService::build_and_persist_ca_monthly_pack(&store, &sink, &sf, "202510", now + 20)),
        Err(EngineError::Forbidden { .. })
    ));

    // 2. Credit Note dated inside SAME month ("202510") exceeding outward invoice from earlier month ("202509")!
    // Put earlier invoice in September ("202509", now - 3_000_000_000 ms), then issue huge CN in October ("202510")
    // so October ("202510") has NEGATIVE net GSTR-3B without underflow/MathOverflow!
    let sept_ms = now - 2_600_000_000;
    let (sept_inv, _) = block_on(TaxService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof.id, invoice_number_override: None,
            place_of_supply_state_code: "27".to_string(), buyer_gstin: Some("27AABCU9603R1ZN".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: party_named("Big Buyer", Some("27AABCU9603R1ZN")),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![GstInvoiceLineInput {
                source_line_id: "s1".to_string(), sku: "BIG".to_string(), title: "Turbine".to_string(),
                hsn_code: "840681".to_string(), uqc: "NOS".to_string(), qty: 1,
                unit_price_minor: 500_000, discount_minor: 0, gst_rate_ppm: 180_000, cess_ppm: 0,
                is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
            }],
            shipping_charge_minor: 0, is_paid: true,
        },
        sept_ms,
    )).expect("sept inv");

    block_on(TaxService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "ref_oct_big".to_string(), original_invoice_id: sept_inv.id,
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "Full return".to_string(),
            portion_numerator_minor: 1, portion_denominator_minor: 1,
        },
        now + 50, // October!
    )).expect("october CN for sept invoice");

    // 3. Build & Persist CA Monthly Pack for "202510"
    let pack = block_on(TaxService::build_and_persist_ca_monthly_pack(&store, &sink, &ctx, "202510", now + 60))
        .expect("ca monthly pack");
    assert_eq!(pack.b2b_count, 1);
    assert_eq!(pack.cdnr_count, 1);
    // Outward 100_000 - Credit 500_000 = -400_000 taxable!
    assert_eq!(pack.gstr3b.outward_taxable_minor, -400_000);
    assert_eq!(pack.gstr3b.net_cgst_minor, -36_000);
    assert_eq!(pack.gstr3b.net_sgst_minor, -36_000);
    assert_eq!(store.count_rows("ca_export_batches", &shop), 1);
    assert_eq!(pack.payload_sha256.len(), 64);

    // .xlsx PK ZIP signature + CSV formula neutralization + XML escaping
    assert!(pack.workbook_xlsx_bytes.starts_with(b"PK\x03\x04"));
    assert!(!pack.tally_safe_csv.contains(",=CMD"));
    assert!(pack.tally_safe_csv.contains("'=CMD"));
    assert!(pack.tally_safe_xml.contains("&amp; Co"));
    assert!(pack.gstr1_portal_json.get("b2b").and_then(|v| v.as_array()).is_some_and(|a| a.len() == 1));
    assert!(pack.gstr1_portal_json.get("cdnr").and_then(|v| v.as_array()).is_some_and(|a| a.len() == 1));
}
