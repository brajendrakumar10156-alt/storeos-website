//! Regression tests for mixed-rate partial credit notes, HSN qty conservation,
//! GST modes/verified-GSTIN gate & TCS/TDS/IRN/reversal gates (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::compliance::ComplianceService;
use crate::einvoice::{mark_irn_pending, record_irn_generated};
use crate::gst_service::GstService;
use crate::migrations::apply_migrations;
use crate::models::{RoundingMode, ShippingTaxStrategy};
use crate::models_gst::{
    AdjustmentKind, GstMode, GstTreatment, IdentifierOwnerKind, NoteKind, PartyAddressSnapshot,
    TaxIdentifierKind, VerificationStatus,
};
use crate::models_gst_inputs::{
    GenerateGstInvoiceInput, GstInvoiceLineInput, IssueCreditOrDebitNoteInput, SaveTaxConfigInput,
    UpsertGstinProfileInput, UpsertTaxIdentifierInput, WithholdingRuleConfig,
};
use crate::service::TaxService;
use crate::test_sqlite::{owner_ctx, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use storeos_kernel::types::{
    CustomerId, EngineError, OrderId, SecretString, ShopId, TaxGstinProfileId,
};

fn master_key() -> SecretString {
    SecretString::new("0123456789abcdef0123456789abcdef")
}

pub(crate) fn review_party(name: &str, state: &str, gstin: Option<&str>, country: &str) -> PartyAddressSnapshot {
    PartyAddressSnapshot {
        legal_name: name.to_string(), trade_name: None, gstin: gstin.map(str::to_string),
        state_code: state.to_string(), address_line_1: "101 Tech Park".to_string(),
        address_line_2: None, city: "Mumbai".to_string(), pincode: "400001".to_string(),
        country_code: country.to_string(),
    }
}

pub(crate) fn setup_review_gst(
    store: &RealSqliteStore, sink: &RecordingEventSink, shop: &ShopId, mode: GstMode,
    verify_gstin: bool, enable_wh: bool, now: i64,
) -> TaxGstinProfileId {
    let ctx = owner_ctx(shop.clone());
    let prof = block_on(GstService::upsert_gstin_profile(
        store, sink, &ctx,
        UpsertGstinProfileInput {
            seller_id: None, location_id: None, gstin: "27ABCDE1234F1Z0".to_string(),
            legal_name: "Acme Pvt Ltd".to_string(), trade_name: None,
            address_line_1: "Plot 9 MIDC".to_string(), address_line_2: None,
            city: "Mumbai".to_string(), pincode: "400001".to_string(),
            lut_number: Some("AD270425000123A".to_string()), lut_valid_from_ms: Some(now - 10_000),
            lut_valid_to_ms: Some(now + 10_000_000), fiscal_year: "2025-26".to_string(),
            invoice_prefix: "INV".to_string(), credit_note_prefix: "CN".to_string(),
        },
        now,
    )).expect("prof");
    block_on(GstService::save_tax_config(
        store, sink, &ctx,
        SaveTaxConfigInput {
            gst_mode: mode, composition_rate_ppm: if mode == GstMode::Composition { 10_000 } else { 0 },
            default_gstin_profile_id: Some(prof.id.clone()), seller_state_code: Some("27".to_string()),
            annual_turnover_minor: 6_000_000_000, eway_threshold_minor: 5_000_000,
            einvoice_turnover_threshold_minor: 5_000_000_000, require_verified_gstin: verify_gstin,
            enable_tcs_tds: enable_wh, b2cl_threshold_minor: 10_000_000, rounding_mode: RoundingMode::PerLine,
            cash_rounding_interval_minor: 0, shipping_tax_strategy: ShippingTaxStrategy::HighestItemRate,
            fixed_shipping_tax_bps: 0, shipping_sac_code: "996812".to_string(), seller_upi_vpa: None,
        },
        now,
    )).expect("cfg");
    prof.id
}

pub(crate) fn review_inv_line(id: &str, hsn: &str, qty: i64, price: i64, gst_ppm: i64, exempt: bool) -> GstInvoiceLineInput {
    GstInvoiceLineInput {
        source_line_id: id.to_string(), sku: id.to_string(), title: id.to_string(),
        hsn_code: hsn.to_string(), uqc: "NOS".to_string(), qty, unit_price_minor: price,
        discount_minor: 0, gst_rate_ppm: gst_ppm, cess_ppm: 0, is_eco_9_5: false,
        is_exempt_or_nil: exempt, spv_pretaxed_offset_minor: 0,
    }
}

#[test]
fn mixed_rate_partial_credit_note_splits_tax_and_hsn_qty_correctly() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");
    let prof_id = setup_review_gst(&store, &sink, &shop, GstMode::ExclusiveB2B, false, false, now);

    // Inter-state invoice: 0% exempt item (10_000, qty 1) + 18% taxable item (2 x 5_000 = 10_000 + 1_800 IGST)
    let (inv, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: review_party("Buyer KA", "29", Some("29ABCDE1234F1ZW"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![
                review_inv_line("li_zero", "490110", 1, 10_000, 0, true),
                review_inv_line("li_taxed", "851712", 2, 5_000, 180_000, false),
            ],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 5,
    )).expect("mixed inv");
    assert_eq!(inv.igst_minor, 1_800);

    let cn1 = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "rf_1".to_string(), original_invoice_id: inv.id.clone(),
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "50% return".to_string(),
            portion_numerator_minor: 1, portion_denominator_minor: 2,
        },
        now + 10,
    )).expect("cn1");
    assert_eq!(cn1.igst_minor, 900);
    let zero_share = cn1.recorded_share_lines.iter().find(|s| s.source_line_id == "li_zero").expect("zero");
    let taxed_share = cn1.recorded_share_lines.iter().find(|s| s.source_line_id == "li_taxed").expect("taxed");
    assert_eq!(zero_share.igst_minor, 0, "0% exempt line must never get IGST on partial CN");
    assert_eq!(taxed_share.igst_minor, 900);

    let cn2 = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "rf_2".to_string(), original_invoice_id: inv.id,
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "final 50%".to_string(),
            portion_numerator_minor: 1, portion_denominator_minor: 2,
        },
        now + 11,
    )).expect("cn2");
    let q_8517_1 = cn1.hsn_summary.iter().find(|h| h.hsn_code == "851712").map_or(0, |h| h.total_qty);
    let q_8517_2 = cn2.hsn_summary.iter().find(|h| h.hsn_code == "851712").map_or(0, |h| h.total_qty);
    assert_eq!(q_8517_1 + q_8517_2, 2, "HSN qty across full split must stay 100%");

    let (inv2, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id, invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: None,
            buyer_gst_category: GstTreatment::Consumer, buyer_snapshot: review_party("Cons", "29", None, "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![review_inv_line("l_p", "851712", 3, 10_000, 180_000, false)],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 12,
    )).expect("inv2");
    let cn_adj = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "rf_adj".to_string(), original_invoice_id: inv2.id,
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::PriceAdjustment,
            note_number_override: None, reason: "Price drop".to_string(),
            portion_numerator_minor: 1, portion_denominator_minor: 5,
        },
        now + 13,
    )).expect("cn_adj");
    assert!(cn_adj.hsn_summary.iter().all(|h| h.total_qty == 0));
}

#[test]
fn zero_gst_composition_b2b_block_and_verified_gstin_gate() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");

    for mode in [GstMode::ZeroGst, GstMode::Composition] {
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let prof_id = setup_review_gst(&store, &sink, &shop, mode, false, false, now);
        let err = block_on(GstService::generate_gst_invoice(
            &store, &sink, &ctx,
            GenerateGstInvoiceInput {
                order_id: OrderId::new(), gstin_profile_id: prof_id, invoice_number_override: None,
                place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
                buyer_gst_category: GstTreatment::RegisteredRegular,
                buyer_snapshot: review_party("B2B", "29", Some("29ABCDE1234F1ZW"), "IN"),
                dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
                is_self_invoice: false, prefer_lut_wop: false,
                lines: vec![review_inv_line("l1", "610910", 1, 10_000, 180_000, false)],
                shipping_charge_minor: 0, is_paid: true,
            },
            now + 5,
        ));
        assert!(matches!(err, Err(EngineError::Validation { code: "B2B_FORBIDDEN_IN_MODE", .. })));
    }

    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let prof_id = setup_review_gst(&store, &sink, &shop, GstMode::ExclusiveB2B, true, false, now);
    let b2b_req = || GenerateGstInvoiceInput {
        order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
        place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
        buyer_gst_category: GstTreatment::RegisteredRegular,
        buyer_snapshot: review_party("Buyer KA", "29", Some("29ABCDE1234F1ZW"), "IN"),
        dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
        is_self_invoice: false, prefer_lut_wop: false,
        lines: vec![review_inv_line("l1", "851712", 1, 10_000, 180_000, false)],
        shipping_charge_minor: 0, is_paid: true,
    };
    assert!(matches!(
        block_on(GstService::generate_gst_invoice(&store, &sink, &ctx, b2b_req(), now + 5)),
        Err(EngineError::Validation { code: "BUYER_GSTIN_NOT_VERIFIED", .. })
    ));

    let key = master_key();
    block_on(TaxService::upsert_tax_identifier(
        &store, &sink, &ctx, &key,
        UpsertTaxIdentifierInput {
            owner_kind: IdentifierOwnerKind::Customer, owner_id: CustomerId::new().to_string(),
            identifier_kind: TaxIdentifierKind::Gstin, raw_value: "29ABCDE1234F1ZW".to_string(),
            country_code: "IN".to_string(), state_code: Some("29".to_string()),
            gst_category: GstTreatment::RegisteredRegular, verification_status: VerificationStatus::Verified,
        },
        now + 6,
    )).expect("verify gstin");
    let (ok_inv, _) = block_on(GstService::generate_gst_invoice(&store, &sink, &ctx, b2b_req(), now + 7)).expect("ok");
    assert_eq!(ok_inv.buyer_gstin.as_deref(), Some("29ABCDE1234F1ZW"));
}

#[test]
fn withholding_gates_double_reversal_and_fy_base_reduction() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let key = master_key();
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");
    let prof_id = setup_review_gst(&store, &sink, &shop, GstMode::ExclusiveB2B, false, false, now);

    let (inv, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: review_party("Heavy", "29", Some("29ABCDE1234F1ZW"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![review_inv_line("g1", "845811", 1, 600_000_000, 180_000, false)],
            shipping_charge_minor: 0, is_paid: false,
        },
        now + 10,
    )).expect("inv");

    let tds_rule = WithholdingRuleConfig {
        section_code: "194Q".to_string(), threshold_minor: 500_000_000, rate_ppm: 1_000,
        no_pan_rate_ppm: 50_000, only_on_excess: true, base_includes_gst: false, add_to_invoice_total: false,
    };
    assert!(matches!(
        block_on(ComplianceService::evaluate_and_record_withholding(
            &store, &sink, &ctx, &key, "2025-26", &inv.id, Some("ABCDE1234F"), &tds_rule, now + 11,
        )),
        Err(EngineError::InvalidStateTransition { from, .. }) if from == "TCS_TDS_DISABLED"
    ));

    block_on(GstService::save_tax_config(
        &store, &sink, &ctx,
        SaveTaxConfigInput {
            gst_mode: GstMode::ExclusiveB2B, composition_rate_ppm: 0,
            default_gstin_profile_id: Some(prof_id.clone()), seller_state_code: Some("27".to_string()),
            annual_turnover_minor: 6_000_000_000, eway_threshold_minor: 5_000_000,
            einvoice_turnover_threshold_minor: 5_000_000_000, require_verified_gstin: false,
            enable_tcs_tds: true, b2cl_threshold_minor: 10_000_000, rounding_mode: RoundingMode::PerLine,
            cash_rounding_interval_minor: 0, shipping_tax_strategy: ShippingTaxStrategy::HighestItemRate,
            fixed_shipping_tax_bps: 0, shipping_sac_code: "996812".to_string(), seller_upi_vpa: None,
        },
        now + 12,
    )).expect("enable wh");

    let (irn_inv, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: review_party("Heavy 2", "29", Some("29ABCDE1234F1ZW"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![review_inv_line("g2", "845811", 1, 600_000_000, 180_000, false)],
            shipping_charge_minor: 0, is_paid: false,
        },
        now + 13,
    )).expect("irn inv");
    let _ = block_on(mark_irn_pending(&store, &sink, &ctx, &irn_inv.id, now + 14)).expect("pend");
    let _ = block_on(record_irn_generated(&store, &sink, &ctx, &irn_inv.id, &"a".repeat(64), "11202500001", "2025-10-09 10:00:00", "qr", None, now + 15)).expect("irn gen");
    assert!(matches!(
        block_on(ComplianceService::evaluate_and_record_withholding(
            &store, &sink, &ctx, &key, "2025-26", &irn_inv.id, Some("ABCDE1234F"),
            &WithholdingRuleConfig { add_to_invoice_total: true, ..tds_rule.clone() },
            now + 16,
        )),
        Err(EngineError::InvalidStateTransition { from, .. }) if from == "IRN_GENERATED"
    ));

    let wh1 = block_on(ComplianceService::evaluate_and_record_withholding(
        &store, &sink, &ctx, &key, "2025-26", &inv.id, Some("ABCDE1234F"), &tds_rule, now + 17,
    )).expect("wh1");
    assert_eq!(wh1.withheld_minor, 100_000);

    let full_cn = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "rf_full".to_string(), original_invoice_id: inv.id.clone(),
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "Cancel deal".to_string(),
            portion_numerator_minor: 1, portion_denominator_minor: 1,
        },
        now + 18,
    )).expect("full cn");
    let rev1 = block_on(ComplianceService::reverse_withholding_on_credit_note(&store, &sink, &ctx, &full_cn.id, now + 19)).expect("rev1");
    assert_eq!(rev1.len(), 1);
    assert!(matches!(
        block_on(ComplianceService::reverse_withholding_on_credit_note(&store, &sink, &ctx, &full_cn.id, now + 20)),
        Err(EngineError::InvalidStateTransition { from, .. }) if from == "WITHHOLDING_ALREADY_REVERSED"
    ));

    let dn = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "dn_1".to_string(), original_invoice_id: inv.id,
            note_kind: NoteKind::DebitNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "Extra".to_string(),
            portion_numerator_minor: 1, portion_denominator_minor: 10,
        },
        now + 21,
    )).expect("dn");
    assert!(matches!(
        block_on(ComplianceService::reverse_withholding_on_credit_note(&store, &sink, &ctx, &dn.id, now + 22)),
        Err(EngineError::InvalidStateTransition { from, .. }) if from == "DEBIT_NOTE"
    ));

    let (next_inv, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id, invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: review_party("Buyer KA", "29", Some("29ABCDE1234F1ZW"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![review_inv_line("n1", "845811", 1, 400_000_000, 180_000, false)],
            shipping_charge_minor: 0, is_paid: false,
        },
        now + 23,
    )).expect("next inv");
    let wh2 = block_on(ComplianceService::evaluate_and_record_withholding(
        &store, &sink, &ctx, &key, "2025-26", &next_inv.id, Some("ABCDE1234F"), &tds_rule, now + 24,
    )).expect("wh2");
    assert_eq!(wh2.withheld_minor, 0);
}
