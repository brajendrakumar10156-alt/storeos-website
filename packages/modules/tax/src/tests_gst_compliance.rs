//! India Multi-Branch GST Engine, Treatments, LUT, RCM, ECO 9(5), B2CL,
//! Atomic Sequences & Bounded RecordedShare Credit Note tests (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::engine_gst::calculate_indian_gst_document;
use crate::gst_service::GstService;
use crate::migrations::apply_migrations;
use crate::models::{RoundingMode, ShippingTaxStrategy};
use crate::models_gst::{
    AdjustmentKind, DocumentKind, GstMode, GstTreatment, GstrSection, NoteKind,
    PartyAddressSnapshot, TaxSupplyType,
};
use crate::models_gst_inputs::{
    GenerateGstInvoiceInput, GstInvoiceLineInput, IssueCreditOrDebitNoteInput, SaveTaxConfigInput,
    UpsertGstinProfileInput,
};
use crate::repository_gst::GstRepository;
use crate::test_sqlite::{owner_ctx, storefront_ctx, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use storeos_kernel::types::{EngineError, OrderId, SellerId, ShopId, TaxGstinProfileId};

fn sample_party(name: &str, state: &str, gstin: Option<&str>, country: &str) -> PartyAddressSnapshot {
    PartyAddressSnapshot {
        legal_name: name.to_string(), trade_name: None, gstin: gstin.map(str::to_string),
        state_code: state.to_string(), address_line_1: "12 MG Road".to_string(),
        address_line_2: None, city: "Mumbai".to_string(), pincode: "400001".to_string(),
        country_code: country.to_string(),
    }
}

fn gst_line(id: &str, hsn: &str, price: i64, gst_ppm: i64, eco: bool) -> GstInvoiceLineInput {
    GstInvoiceLineInput {
        source_line_id: id.to_string(), sku: id.to_string(), title: id.to_string(),
        hsn_code: hsn.to_string(), uqc: "NOS".to_string(), qty: 1, unit_price_minor: price,
        discount_minor: 0, gst_rate_ppm: gst_ppm, cess_ppm: 0, is_eco_9_5: eco,
        is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
    }
}

fn inv_req(
    prof_id: TaxGstinProfileId,
    pos: &str,
    buyer_gstin: Option<&str>,
    treatment: GstTreatment,
    lines: Vec<GstInvoiceLineInput>,
    ship: i64,
    is_paid: bool,
) -> GenerateGstInvoiceInput {
    GenerateGstInvoiceInput {
        order_id: OrderId::new(), gstin_profile_id: prof_id, invoice_number_override: None,
        place_of_supply_state_code: pos.to_string(), buyer_gstin: buyer_gstin.map(str::to_string),
        buyer_gst_category: treatment,
        buyer_snapshot: sample_party("Buyer", pos, buyer_gstin, if treatment == GstTreatment::Overseas { "US" } else { "IN" }),
        dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false, is_self_invoice: false,
        prefer_lut_wop: false, lines, shipping_charge_minor: ship, is_paid,
    }
}

#[allow(clippy::too_many_arguments)]
fn seed_gst_shop(
    store: &RealSqliteStore, sink: &RecordingEventSink, shop: &ShopId, mode: GstMode,
    seller_gstin: &str, seller_id: Option<SellerId>, lut_valid_to: Option<i64>, now: i64,
) -> TaxGstinProfileId {
    let ctx = owner_ctx(shop.clone());
    let prof = block_on(GstService::upsert_gstin_profile(
        store, sink, &ctx,
        UpsertGstinProfileInput {
            seller_id, location_id: None, gstin: seller_gstin.to_string(),
            legal_name: "Acme Commerce Pvt Ltd".to_string(), trade_name: Some("Acme Store".to_string()),
            address_line_1: "Plot 9 MIDC".to_string(), address_line_2: None,
            city: "Mumbai".to_string(), pincode: "400001".to_string(),
            lut_number: lut_valid_to.map(|_| "AD270425000123A".to_string()),
            lut_valid_from_ms: lut_valid_to.map(|_| now - 10_000),
            lut_valid_to_ms: lut_valid_to, fiscal_year: "2025-26".to_string(),
            invoice_prefix: "INV".to_string(), credit_note_prefix: "CN".to_string(),
        },
        now,
    )).expect("upsert gstin profile");

    block_on(GstService::save_tax_config(
        store, sink, &ctx,
        SaveTaxConfigInput {
            gst_mode: mode, composition_rate_ppm: if mode == GstMode::Composition { 10_000 } else { 0 },
            default_gstin_profile_id: Some(prof.id.clone()), seller_state_code: Some(prof.state_code.clone()),
            annual_turnover_minor: 6_000_000_000, eway_threshold_minor: 5_000_000,
            einvoice_turnover_threshold_minor: 5_000_000_000, require_verified_gstin: false,
            enable_tcs_tds: false, b2cl_threshold_minor: 10_000_000, rounding_mode: RoundingMode::PerLine,
            cash_rounding_interval_minor: 0, shipping_tax_strategy: ShippingTaxStrategy::ProportionalSplit,
            fixed_shipping_tax_bps: 0, shipping_sac_code: "996812".to_string(),
            seller_upi_vpa: Some("acme@okaxis".to_string()),
        },
        now,
    )).expect("save tax config");
    prof.id
}

#[test]
fn gst_modes_intra_split_shipping_hsn_and_storefront_block() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop.clone(), None);
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");

    let prof_id = seed_gst_shop(&store, &sink, &shop, GstMode::MrpInclusive, "27ABCDE1234F1Z0", None, None, now);

    assert!(matches!(
        block_on(GstService::save_tax_config(
            &store, &sink, &sf,
            SaveTaxConfigInput {
                gst_mode: GstMode::ZeroGst, composition_rate_ppm: 0, default_gstin_profile_id: None,
                seller_state_code: None, annual_turnover_minor: 0, eway_threshold_minor: 5_000_000,
                einvoice_turnover_threshold_minor: 5_000_000_000, require_verified_gstin: false,
                enable_tcs_tds: false, b2cl_threshold_minor: 10_000_000, rounding_mode: RoundingMode::PerLine,
                cash_rounding_interval_minor: 0, shipping_tax_strategy: ShippingTaxStrategy::HighestItemRate,
                fixed_shipping_tax_bps: 0, shipping_sac_code: "996812".to_string(), seller_upi_vpa: None,
            },
            now,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    let (inv, lines) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        inv_req(
            prof_id, "27", None, GstTreatment::Consumer,
            vec![gst_line("li_1", "620520", 118_000, 180_000, false), gst_line("li_2", "610910", 56_000, 120_000, false)],
            17_400, false,
        ),
        now + 10,
    )).expect("generate mrp inclusive invoice");

    assert_eq!(inv.invoice_number, "INV/25-26/0001");
    assert_eq!(inv.document_kind, DocumentKind::TaxInvoice);
    assert_eq!(inv.supply_type, TaxSupplyType::IntrastateCgstSgst);
    assert_eq!(inv.gstr_section, GstrSection::B2cs);
    assert_eq!(inv.cgst_minor, inv.sgst_minor);
    assert_eq!(inv.igst_minor, 0);
    assert_eq!(inv.total_minor, 118_000 + 56_000 + 17_400);
    assert_eq!(lines.len(), 4);
    assert_eq!(inv.hsn_summary.iter().map(|h| h.taxable_minor).sum::<i64>(), inv.taxable_minor);
    assert!(inv.upi_qr_payload.as_deref().is_some_and(|u| u.starts_with("upi://pay?pa=acme@okaxis")));

    // ExclusiveB2B requires valid Mod-36 buyer GSTIN on Unregistered + odd-paisa equal CGST/SGST
    let b2b_shop = ShopId::new();
    let b2b_prof_id = seed_gst_shop(&store, &sink, &b2b_shop, GstMode::ExclusiveB2B, "27ABCDE1234F1Z0", None, None, now);
    let bad_b2b = block_on(GstService::generate_gst_invoice(
        &store, &sink, &owner_ctx(b2b_shop.clone()),
        inv_req(b2b_prof_id.clone(), "27", None, GstTreatment::Unregistered, vec![gst_line("l1", "8471", 555, 180_000, false)], 0, true),
        now + 20,
    ));
    assert!(matches!(bad_b2b, Err(EngineError::Validation { .. })));

    let (b2b_odd, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &owner_ctx(b2b_shop),
        inv_req(b2b_prof_id, "27", Some("27AABCU9603R1ZN"), GstTreatment::RegisteredRegular, vec![gst_line("l1", "8471", 561, 180_000, false)], 0, true),
        now + 21,
    )).expect("b2b odd split");
    assert_eq!(b2b_odd.cgst_minor, 50);
    assert_eq!(b2b_odd.sgst_minor, 50);
    assert_eq!(b2b_odd.round_off_minor, 1);
    assert_eq!(b2b_odd.gstr_section, GstrSection::B2b);
    assert_eq!(b2b_odd.buyer_pan_number_masked.as_deref(), Some("AA******3R"));

    let prof_dto = block_on(GstRepository::find_gstin_profile_by_id(&store, &shop, &inv.gstin_profile_id)).expect("repo").expect("prof");
    let mut cfg = block_on(GstRepository::find_tax_config(&store, &shop)).expect("repo").expect("cfg");
    cfg.gst_mode = GstMode::Composition;
    let comp_doc = calculate_indian_gst_document(
        &cfg, &prof_dto,
        &inv_req(prof_dto.id.clone(), "27", None, GstTreatment::Consumer, vec![gst_line("c1", "1101", 5_000, 50_000, false)], 0, true),
        now + 30,
    ).expect("composition calc");
    assert_eq!(comp_doc.document_kind, DocumentKind::BillOfSupply);
    assert_eq!(comp_doc.supply_type, TaxSupplyType::CompositionZeroTax);
    assert_eq!(comp_doc.cgst_minor + comp_doc.sgst_minor + comp_doc.igst_minor, 0);
}

#[test]
fn export_lut_rcm_eco95_b2cl_multi_seller_cancel_reissue_and_bounded_cdnr() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");

    let prof_a = seed_gst_shop(&store, &sink, &shop, GstMode::ExclusiveB2B, "27ABCDE1234F1Z0", Some(SellerId::new()), Some(now + 1_000_000), now);
    let prof_b = block_on(GstService::upsert_gstin_profile(
        &store, &sink, &ctx,
        UpsertGstinProfileInput {
            seller_id: Some(SellerId::new()), location_id: None, gstin: "29ABCDE1234F1ZW".to_string(),
            legal_name: "Bengaluru Seller LLP".to_string(), trade_name: None, address_line_1: "10 Indiranagar".to_string(),
            address_line_2: None, city: "Bengaluru".to_string(), pincode: "560038".to_string(),
            lut_number: Some("AD290425000999B".to_string()), lut_valid_from_ms: Some(now - 50_000),
            lut_valid_to_ms: Some(now - 10), fiscal_year: "2025-26".to_string(),
            invoice_prefix: "BLR".to_string(), credit_note_prefix: "BCN".to_string(),
        },
        now + 1,
    )).expect("seller b profile");

    let cfg = block_on(GstRepository::find_tax_config(&store, &shop)).expect("repo").expect("cfg");
    let prof_a_dto = block_on(GstRepository::find_gstin_profile_by_id(&store, &shop, &prof_a)).expect("repo").expect("prof_a");

    let mut wop_req = inv_req(prof_a.clone(), "96", None, GstTreatment::Overseas, vec![gst_line("e1", "998314", 500_000, 180_000, false)], 0, true);
    wop_req.prefer_lut_wop = true;
    let exp_wop = calculate_indian_gst_document(&cfg, &prof_a_dto, &wop_req, now + 5).expect("expwop");
    assert_eq!(exp_wop.gstr_section, GstrSection::Expwop);
    assert_eq!(exp_wop.igst_minor, 0);
    assert!(exp_wop.is_lut_wop);

    let mut wp_req = inv_req(prof_b.id.clone(), "96", None, GstTreatment::Overseas, vec![gst_line("e2", "847130", 500_000, 180_000, false)], 0, true);
    wp_req.prefer_lut_wop = true;
    let exp_wp = calculate_indian_gst_document(&cfg, &prof_b, &wp_req, now + 5).expect("expwp");
    assert_eq!(exp_wp.gstr_section, GstrSection::Expwp);
    assert_eq!(exp_wp.igst_minor, 90_000);
    assert!(!exp_wp.is_lut_wop);

    let mut sez_wop_req = inv_req(prof_a.clone(), "24", Some("24ABCDE1234F1Z6"), GstTreatment::Sez, vec![gst_line("sz", "8517", 200_000, 180_000, false)], 0, true);
    sez_wop_req.prefer_lut_wop = true;
    assert_eq!(calculate_indian_gst_document(&cfg, &prof_a_dto, &sez_wop_req, now + 5).expect("sezwop").gstr_section, GstrSection::Sezwop);

    let mut rcm_req = inv_req(prof_a.clone(), "29", None, GstTreatment::Unregistered, vec![gst_line("r1", "996511", 100_000, 50_000, true)], 0, true);
    rcm_req.is_reverse_charge = true;
    rcm_req.is_self_invoice = true;
    let rcm_doc = calculate_indian_gst_document(&cfg, &prof_a_dto, &rcm_req, now + 6).expect("rcm eco95");
    assert_eq!(rcm_doc.document_kind, DocumentKind::SelfInvoice);
    assert_eq!(rcm_doc.supply_type, TaxSupplyType::ReverseChargeIgst);
    assert_eq!(rcm_doc.gstr_section, GstrSection::Eco95);

    // Multi-seller split on shared order + cancel & re-issue + bounded partial Credit Note
    let shared_order = OrderId::new();
    let mut r_a = inv_req(prof_a.clone(), "27", Some("27AABCU9603R1ZN"), GstTreatment::RegisteredRegular, vec![gst_line("i1", "852852", 1_000_000, 180_000, false)], 0, true);
    r_a.order_id = shared_order.clone();
    let (inv_a1, _) = block_on(GstService::generate_gst_invoice(&store, &sink, &ctx, r_a, now + 10)).expect("seller a");

    let mut r_b = inv_req(prof_b.id, "07", None, GstTreatment::Consumer, vec![gst_line("i2", "847150", 15_000_000, 180_000, false)], 0, true);
    r_b.order_id = shared_order.clone();
    let (inv_b, _) = block_on(GstService::generate_gst_invoice(&store, &sink, &ctx, r_b, now + 11)).expect("seller b");
    assert_eq!(inv_b.gstr_section, GstrSection::B2cl);
    assert_eq!(inv_b.invoice_number, "BLR/25-26/0001");

    let cancelled = block_on(GstService::cancel_gst_invoice(&store, &sink, &ctx, &inv_a1.id, "wrong qty", now + 12)).expect("cancel");
    assert_eq!(cancelled.status, "CANCELLED");

    let mut r_a2 = inv_req(prof_a, "27", Some("27AABCU9603R1ZN"), GstTreatment::RegisteredRegular, vec![gst_line("i1", "852852", 1_000_000, 180_000, false)], 0, true);
    r_a2.order_id = shared_order;
    let (inv_a2, _) = block_on(GstService::generate_gst_invoice(&store, &sink, &ctx, r_a2, now + 13)).expect("reissue");
    assert_eq!(inv_a2.invoice_number, "INV/25-26/0002");
    assert_eq!(inv_a2.total_minor, 1_180_000);

    let cn1 = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "ref_1".to_string(), original_invoice_id: inv_a2.id.clone(),
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "Partial defect".to_string(),
            portion_numerator_minor: 600_000, portion_denominator_minor: 1_180_000,
        },
        now + 14,
    )).expect("cn1 ok");
    assert_eq!(cn1.total_minor, 600_000);
    assert_eq!(cn1.gstr_section, GstrSection::Cdnr);

    let over = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "ref_over".to_string(), original_invoice_id: inv_a2.id.clone(),
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "Too much".to_string(),
            portion_numerator_minor: 580_001, portion_denominator_minor: 1_180_000,
        },
        now + 15,
    ));
    assert!(matches!(over, Err(EngineError::Validation { .. })));

    let cn2 = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "ref_2".to_string(), original_invoice_id: inv_a2.id,
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "Rest".to_string(),
            portion_numerator_minor: 580_000, portion_denominator_minor: 1_180_000,
        },
        now + 16,
    )).expect("cn2 ok");
    assert_eq!(cn2.total_minor, 580_000);
    assert_eq!(cn1.cgst_minor + cn2.cgst_minor, inv_a2.cgst_minor);
    assert_eq!(cn1.taxable_minor + cn2.taxable_minor, inv_a2.taxable_minor);
}

#[test]
fn tdd_spv_pretaxed_offset_prevents_double_gst_on_invoice_and_credit_note() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_700_600_000_000;
    block_on(apply_migrations(&store, now)).expect("migrations");

    let prof_a = seed_gst_shop(
        &store, &sink, &shop, GstMode::MrpInclusive, "27AABCU9603R1ZN", None, None, now,
    );

    // ₹1,180 item MRP inclusive @ 18% GST, settled ₹590 by SPV voucher (tax already paid at issuance)
    let mut partial_spv = gst_line("spv1", "852852", 118_000, 180_000, false);
    partial_spv.spv_pretaxed_offset_minor = 59_000;
    let req_partial = inv_req(
        prof_a.clone(), "27", None, GstTreatment::Consumer, vec![partial_spv], 0, true,
    );
    let (inv_part, lines_part) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx, req_partial, now + 10,
    ))
    .expect("partial spv inv");
    assert_eq!(lines_part.first().expect("line").spv_pretaxed_offset_minor, 59_000);
    assert_eq!(inv_part.taxable_minor, 50_000);
    assert_eq!(inv_part.cgst_minor, 4_500);
    assert_eq!(inv_part.sgst_minor, 4_500);
    assert_eq!(inv_part.total_minor, 59_000);

    let cn_part = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "ref_spv_half".to_string(),
            original_invoice_id: inv_part.id,
            note_kind: NoteKind::CreditNote,
            adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None,
            reason: "Partial SPV return".to_string(),
            portion_numerator_minor: 1,
            portion_denominator_minor: 2,
        },
        now + 11,
    ))
    .expect("cn partial spv");
    assert_eq!(cn_part.taxable_minor, 25_000);
    assert_eq!(cn_part.cgst_minor, 2_250);
    assert_eq!(cn_part.sgst_minor, 2_250);

    // 100% SPV voucher settlement -> 0 outward GST liability & clean 0-tax credit note
    let mut full_spv = gst_line("spv2", "852852", 118_000, 180_000, false);
    full_spv.spv_pretaxed_offset_minor = 118_000;
    let (inv_full, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        inv_req(prof_a.clone(), "27", None, GstTreatment::Consumer, vec![full_spv], 0, true),
        now + 12,
    ))
    .expect("full spv inv");
    assert_eq!(inv_full.taxable_minor, 0);
    assert_eq!(inv_full.cgst_minor, 0);
    assert_eq!(inv_full.total_minor, 0);

    let cn_full = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "ref_spv_full".to_string(),
            original_invoice_id: inv_full.id.clone(),
            note_kind: NoteKind::CreditNote,
            adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None,
            reason: "Full SPV return".to_string(),
            portion_numerator_minor: 1,
            portion_denominator_minor: 1,
        },
        now + 13,
    ))
    .expect("cn full spv must not divide by zero");
    assert_eq!(cn_full.total_minor, 0);
    assert_eq!(cn_full.cgst_minor, 0);

    // SPV offset exceeding line gross rejected
    let mut over_spv = gst_line("spv3", "852852", 100_000, 180_000, false);
    over_spv.spv_pretaxed_offset_minor = 100_001;
    let err = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        inv_req(prof_a.clone(), "27", None, GstTreatment::Consumer, vec![over_spv], 0, true),
        now + 14,
    ))
    .expect_err("spv offset > gross must fail");
    assert!(matches!(err, EngineError::Validation { code: "SPV_OFFSET_EXCEEDS_LINE", .. }));

    // 100% SPV item + shipping preserves shipping GST under ProportionalSplit & WeightedBlended
    let mut ship_spv = gst_line("spv4", "852852", 118_000, 180_000, false);
    ship_spv.spv_pretaxed_offset_minor = 118_000;
    let (inv_ship, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        inv_req(prof_a.clone(), "27", None, GstTreatment::Consumer, vec![ship_spv], 11_800, true),
        now + 15,
    ))
    .expect("100% spv + shipping must bill shipping gst");
    assert_eq!(inv_ship.taxable_minor, 10_000);
    assert_eq!(inv_ship.cgst_minor, 900);
    assert_eq!(inv_ship.total_minor, 11_800);

    // Second 0-total credit note or duplicate refund_id blocked cleanly
    let replay_err = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "ref_spv_full_2".to_string(),
            original_invoice_id: inv_full.id,
            note_kind: NoteKind::CreditNote,
            adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None,
            reason: "Replay zero inv".to_string(),
            portion_numerator_minor: 1,
            portion_denominator_minor: 1,
        },
        now + 16,
    ))
    .expect_err("second 0-total credit note must fail");
    assert!(matches!(replay_err, EngineError::Validation { code: "CREDIT_NOTE_EXCEEDS_INVOICE", .. }));

    // ExclusiveB2B SPV offset (1000 base + 18% = 1180 total; 590 SPV leaves 500 base + 90 GST)
    let b2b_spv_shop = ShopId::new();
    let b2b_spv_prof = seed_gst_shop(&store, &sink, &b2b_spv_shop, GstMode::ExclusiveB2B, "27ABCDE1234F1Z0", None, None, now);
    let mut b2b_line = gst_line("spv_b2b", "852852", 100_000, 180_000, false);
    b2b_line.spv_pretaxed_offset_minor = 59_000;
    let (b2b_half, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &owner_ctx(b2b_spv_shop),
        inv_req(b2b_spv_prof, "27", Some("27AABCU9603R1ZN"), GstTreatment::RegisteredRegular, vec![b2b_line], 0, true),
        now + 17,
    ))
    .expect("b2b partial spv");
    assert_eq!(b2b_half.taxable_minor, 50_000);
    assert_eq!(b2b_half.cgst_minor, 4_500);
    assert_eq!(b2b_half.total_minor, 59_000);
}
