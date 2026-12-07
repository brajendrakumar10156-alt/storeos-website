//! NIC e-Invoice JSON v1.1, `2150` Duplicate IRN Recovery, e-Waybill Rules
//! & TDS/TCS Withholding (`194Q`/`194O`/`206C1H`/`393`, LDC cap & reversal) tests (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::compliance::ComplianceService;
use crate::einvoice::{
    build_nic_einvoice_json_v1_1, mark_irn_pending, record_irn_generated, recover_duplicate_irn_2150,
};
use crate::gst_service::GstService;
use crate::migrations::apply_migrations;
use crate::models::{RoundingMode, ShippingTaxStrategy};
use crate::models_gst::{
    AdjustmentKind, GstMode, GstTreatment, IrnStatus, NoteKind, PartyAddressSnapshot,
};
use crate::models_gst_inputs::{
    CreateEwayBillInput, EwayTransactionType, GenerateGstInvoiceInput, GstInvoiceLineInput,
    HsnGstRateDiscount, IssueCreditOrDebitNoteInput, SaveTaxConfigInput, UpsertGstinProfileInput,
    WithholdingRuleConfig,
};
use crate::repository_gst::GstRepository;
use crate::test_sqlite::{owner_ctx, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use storeos_kernel::types::{EngineError, GstInvoiceId, OrderId, SecretString, ShopId};

fn master_key() -> SecretString {
    SecretString::new("0123456789abcdef0123456789abcdef")
}

fn party(name: &str, state: &str, pin: &str, gstin: Option<&str>, country: &str) -> PartyAddressSnapshot {
    PartyAddressSnapshot {
        legal_name: name.to_string(), trade_name: None, gstin: gstin.map(str::to_string),
        state_code: state.to_string(), address_line_1: "101 Tech Park".to_string(),
        address_line_2: None, city: "Mumbai".to_string(), pincode: pin.to_string(),
        country_code: country.to_string(),
    }
}

fn setup_profile_and_config(store: &RealSqliteStore, sink: &RecordingEventSink, shop: &ShopId, now: i64) -> storeos_kernel::types::TaxGstinProfileId {
    let ctx = owner_ctx(shop.clone());
    let prof = block_on(GstService::upsert_gstin_profile(
        store, sink, &ctx,
        UpsertGstinProfileInput {
            seller_id: None, location_id: None, gstin: "27ABCDE1234F1Z0".to_string(),
            legal_name: "Acme Commerce Pvt Ltd".to_string(), trade_name: None,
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
            gst_mode: GstMode::ExclusiveB2B, composition_rate_ppm: 0,
            default_gstin_profile_id: Some(prof.id.clone()), seller_state_code: Some("27".to_string()),
            annual_turnover_minor: 6_000_000_000, eway_threshold_minor: 5_000_000,
            einvoice_turnover_threshold_minor: 5_000_000_000, require_verified_gstin: false,
            enable_tcs_tds: true, b2cl_threshold_minor: 10_000_000, rounding_mode: RoundingMode::PerLine,
            cash_rounding_interval_minor: 0, shipping_tax_strategy: ShippingTaxStrategy::HighestItemRate,
            fixed_shipping_tax_bps: 0, shipping_sac_code: "996812".to_string(), seller_upi_vpa: None,
        },
        now,
    )).expect("cfg");
    prof.id
}

#[test]
fn nic_einvoice_json_negative_discount_collapse_overseas_and_2150_recovery() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");
    let prof_id = setup_profile_and_config(&store, &sink, &shop, now);

    // 1. B2B Goods invoice + negative promo discount grouped by (HSN, GstRt)
    let (inv_b2b, lines_b2b) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: party("Karnataka Buyer", "29", "560001", Some("29ABCDE1234F1ZW"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![
                GstInvoiceLineInput {
                    source_line_id: "l1".to_string(), sku: "K1".to_string(), title: "Kurtas".to_string(),
                    hsn_code: "610910".to_string(), uqc: "NOS".to_string(), qty: 1,
                    unit_price_minor: 100_000, discount_minor: 0, gst_rate_ppm: 120_000, cess_ppm: 0,
                    is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
                },
                GstInvoiceLineInput {
                    source_line_id: "l2".to_string(), sku: "K2".to_string(), title: "Trousers".to_string(),
                    hsn_code: "610910".to_string(), uqc: "NOS".to_string(), qty: 1,
                    unit_price_minor: 100_000, discount_minor: 0, gst_rate_ppm: 120_000, cess_ppm: 0,
                    is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
                },
            ],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 10,
    )).expect("b2b inv");

    let nic = build_nic_einvoice_json_v1_1(
        &inv_b2b,
        &lines_b2b,
        &[HsnGstRateDiscount { hsn_code: "610910".to_string(), gst_rate_ppm: 120_000, discount_minor: 20_000 }],
    ).expect("build nic v1.1");
    assert_eq!(nic.get("Version").and_then(|v| v.as_str()), Some("1.1"));
    let items = nic.get("ItemList").and_then(|v| v.as_array()).expect("ItemList array");
    assert_eq!(items.len(), 2);
    // Negative discount collapsed proportionally: 200.00 INR split -> 100.00 each
    assert_eq!(items.first().and_then(|x| x.get("Discount")).and_then(|v| v.as_f64()), Some(100.0));
    assert_eq!(items.get(1).and_then(|x| x.get("Discount")).and_then(|v| v.as_f64()), Some(100.0));

    // 2. Overseas BuyerDtls formatting -> URP / 96 / 999999 + IsServc="Y" for 998314
    let (inv_exp, lines_exp) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id, invoice_number_override: None,
            place_of_supply_state_code: "96".to_string(), buyer_gstin: None,
            buyer_gst_category: GstTreatment::Overseas,
            buyer_snapshot: party("US Corp", "96", "94105", None, "US"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![GstInvoiceLineInput {
                source_line_id: "s1".to_string(), sku: "SRV".to_string(), title: "Consulting".to_string(),
                hsn_code: "998314".to_string(), uqc: "OTH".to_string(), qty: 1,
                unit_price_minor: 300_000, discount_minor: 0, gst_rate_ppm: 180_000, cess_ppm: 0,
                is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
            }],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 11,
    )).expect("overseas inv");
    let nic_exp = build_nic_einvoice_json_v1_1(&inv_exp, &lines_exp, &[]).expect("nic exp");
    let buyer_dtls = nic_exp.get("BuyerDtls").expect("BuyerDtls");
    assert_eq!(buyer_dtls.get("Gstin").and_then(|v| v.as_str()), Some("URP"));
    assert_eq!(buyer_dtls.get("Pos").and_then(|v| v.as_str()), Some("96"));
    assert_eq!(buyer_dtls.get("Pin").and_then(|v| v.as_i64()), Some(999999));
    assert_eq!(
        nic_exp.get("ItemList").and_then(|v| v.as_array()).and_then(|a| a.first()).and_then(|i| i.get("IsServc")).and_then(|v| v.as_str()),
        Some("Y")
    );

    // 3. Duplicate IRN 2150 Recovery rejects tampered BuyerGstin or delta > 100 paise (101)
    let pending = block_on(mark_irn_pending(&store, &sink, &ctx, &inv_b2b.id, now + 12)).expect("pending");
    assert_eq!(pending.irn_status, IrnStatus::Pending);

    let fake_irn = "a".repeat(64);
    let bad_total = block_on(recover_duplicate_irn_2150(
        &store, &sink, &ctx, &inv_b2b.id, Some("29ABCDE1234F1ZW"),
        inv_b2b.total_minor + 101, &fake_irn, "11202500001", "2025-10-12 10:00:00", "qr_jwt", now + 13,
    ));
    assert!(matches!(bad_total, Err(EngineError::Validation { code: "IRN_2150_TOTAL_MISMATCH", .. })));

    let bad_buyer = block_on(recover_duplicate_irn_2150(
        &store, &sink, &ctx, &inv_b2b.id, Some("27AABCU9603R1ZN"),
        inv_b2b.total_minor, &fake_irn, "11202500001", "2025-10-12 10:00:00", "qr_jwt", now + 13,
    ));
    assert!(matches!(bad_buyer, Err(EngineError::Validation { code: "IRN_2150_BUYER_MISMATCH", .. })));

    let recovered = block_on(recover_duplicate_irn_2150(
        &store, &sink, &ctx, &inv_b2b.id, Some("29ABCDE1234F1ZW"),
        inv_b2b.total_minor + 50, &fake_irn, "11202500001", "2025-10-12 10:00:00", "qr_jwt", now + 14,
    )).expect("recover within 100p tolerance");
    assert_eq!(recovered.irn_status, IrnStatus::Generated);
    assert!(recovered.is_frozen);

    // Past 24h cancellation blocked after IRN generated
    assert!(matches!(
        block_on(GstService::cancel_gst_invoice(&store, &sink, &ctx, &inv_b2b.id, "late cancel", now + 100_000_000)),
        Err(EngineError::InvalidStateTransition { .. })
    ));

    // Normal IRN generation on inv_exp works and freezes
    let irn2 = "b".repeat(64);
    let gen_inv = block_on(record_irn_generated(&store, &sink, &ctx, &inv_exp.id, &irn2, "11202500002", "2025-10-12 11:00:00", "qr2", None, now + 15)).expect("gen");
    assert_eq!(gen_inv.irn.as_deref(), Some(irn2.as_str()));
}

#[test]
fn eway_bill_guards_and_tds_tcs_194q_206c1h_ldc_cap_reversal() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let key = master_key();
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");
    let prof_id = setup_profile_and_config(&store, &sink, &shop, now);

    // Services-only invoice -> E-Waybill rejected
    let (srv_inv, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "27".to_string(), buyer_gstin: Some("27AABCU9603R1ZN".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: party("Service Buyer", "27", "400001", Some("27AABCU9603R1ZN"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![GstInvoiceLineInput {
                source_line_id: "s1".to_string(), sku: "SRV".to_string(), title: "Audit".to_string(),
                hsn_code: "998221".to_string(), uqc: "OTH".to_string(), qty: 1,
                unit_price_minor: 6_000_000, discount_minor: 0, gst_rate_ppm: 180_000, cess_ppm: 0,
                is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
            }],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 10,
    )).expect("srv inv");

    assert!(matches!(
        block_on(ComplianceService::create_eway_bill(
            &store, &sink, &ctx,
            CreateEwayBillInput {
                gst_invoice_id: srv_inv.id, transaction_type: EwayTransactionType::Regular,
                dispatch_pincode: "400001".to_string(), delivery_pincode: "560001".to_string(),
                distance_km: 980, transporter_id: None, vehicle_no: None, generate_by_irn: false,
            },
            now + 11,
        )),
        Err(EngineError::Validation { code: "EWAY_SERVICES_ONLY_FORBIDDEN", .. })
    ));

    // Goods invoice (taxable 520,000,000 paise = ₹52L > ₹50L 194Q/206C1H threshold!)
    let (goods_inv, _) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id, invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: party("Heavy Buyer", "29", "560001", Some("29ABCDE1234F1ZW"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![GstInvoiceLineInput {
                source_line_id: "g1".to_string(), sku: "MACH-1".to_string(), title: "CNC Lathe".to_string(),
                hsn_code: "845811".to_string(), uqc: "NOS".to_string(), qty: 1,
                unit_price_minor: 520_000_000, discount_minor: 0, gst_rate_ppm: 180_000, cess_ppm: 0,
                is_eco_9_5: false, is_exempt_or_nil: false, spv_pretaxed_offset_minor: 0,
            }],
            shipping_charge_minor: 0, is_paid: false,
        },
        now + 12,
    )).expect("goods inv");

    // Same-pincode distance=0 rejected; >0 succeeds
    assert!(matches!(
        block_on(ComplianceService::create_eway_bill(
            &store, &sink, &ctx,
            CreateEwayBillInput {
                gst_invoice_id: goods_inv.id.clone(), transaction_type: EwayTransactionType::Regular,
                dispatch_pincode: "400001".to_string(), delivery_pincode: "400001".to_string(),
                distance_km: 0, transporter_id: None, vehicle_no: Some("MH01AB1234".to_string()), generate_by_irn: false,
            },
            now + 13,
        )),
        Err(EngineError::Validation { code: "EWAY_ZERO_DISTANCE_SAME_PINCODE", .. })
    ));

    let ewb = block_on(ComplianceService::create_eway_bill(
        &store, &sink, &ctx,
        CreateEwayBillInput {
            gst_invoice_id: goods_inv.id.clone(), transaction_type: EwayTransactionType::Regular,
            dispatch_pincode: "400001".to_string(), delivery_pincode: "560001".to_string(),
            distance_km: 980, transporter_id: None, vehicle_no: Some("MH01AB1234".to_string()), generate_by_irn: false,
        },
        now + 14,
    )).expect("ewb ok");
    assert_eq!(ewb.distance_km, 980);

    // EWB-by-IRN blocked for Credit Notes!
    let cn = block_on(GstService::issue_credit_or_debit_note(
        &store, &sink, &ctx,
        IssueCreditOrDebitNoteInput {
            refund_id: "r_50".to_string(), original_invoice_id: goods_inv.id.clone(),
            note_kind: NoteKind::CreditNote, adjustment_kind: AdjustmentKind::Standard,
            note_number_override: None, reason: "Partial".to_string(),
            portion_numerator_minor: 1, portion_denominator_minor: 2,
        },
        now + 15,
    )).expect("cn");
    let cn_as_inv = GstInvoiceId::parse(cn.id.as_str()).expect("ulid");
    assert!(matches!(
        block_on(ComplianceService::create_eway_bill(
            &store, &sink, &ctx,
            CreateEwayBillInput {
                gst_invoice_id: cn_as_inv, transaction_type: EwayTransactionType::Regular,
                dispatch_pincode: "400001".to_string(), delivery_pincode: "560001".to_string(),
                distance_km: 980, transporter_id: None, vehicle_no: None, generate_by_irn: true,
            },
            now + 16,
        )),
        Err(EngineError::Validation { code: "EWAY_BY_IRN_FORBIDDEN_FOR_NOTE", .. })
    ));

    // LDC Cap (0.05% = 500 ppm up to 15_000_000 excess) + 194Q TDS + 206C1H TCS + Credit Note reversal
    let ldc = block_on(ComplianceService::upsert_lower_deduction_cert(
        &store, &sink, &ctx, &key, "ABCDE1234F", "194Q", "LDC-2025-01",
        500, 15_000_000, now - 10_000, now + 10_000_000, now + 17,
    )).expect("ldc");
    assert_eq!(ldc.pan_number_masked, "AB******4F");

    let wh_194q = block_on(ComplianceService::evaluate_and_record_withholding(
        &store, &sink, &ctx, &key, "2025-26", &goods_inv.id, Some("ABCDE1234F"),
        &WithholdingRuleConfig {
            section_code: "194Q".to_string(), threshold_minor: 500_000_000, rate_ppm: 1_000,
            no_pan_rate_ppm: 50_000, only_on_excess: true, base_includes_gst: false, add_to_invoice_total: false,
        },
        now + 18,
    )).expect("194q ok");
    // Excess over ₹50L = 20_000_000: 15_000_000 @ 0.05% (7_500) + 5_000_000 @ 0.1% (5_000) = 12_500!
    assert_eq!(wh_194q.withheld_minor, 12_500);

    // 206C1H TCS adds to invoice.total_minor!
    let orig_total = goods_inv.total_minor;
    let wh_tcs = block_on(ComplianceService::evaluate_and_record_withholding(
        &store, &sink, &ctx, &key, "2025-26", &goods_inv.id, Some("ABCDE1234F"),
        &WithholdingRuleConfig {
            section_code: "206C1H".to_string(), threshold_minor: 500_000_000, rate_ppm: 1_000,
            no_pan_rate_ppm: 10_000, only_on_excess: true, base_includes_gst: true, add_to_invoice_total: true,
        },
        now + 19,
    )).expect("206c1h");
    let inv_after_tcs = block_on(GstRepository::find_invoice_by_id(&store, &shop, &goods_inv.id)).expect("repo").expect("inv");
    assert_eq!(inv_after_tcs.tcs_minor, wh_tcs.withheld_minor);
    assert_eq!(inv_after_tcs.total_minor, orig_total + wh_tcs.withheld_minor);

    let revs = block_on(ComplianceService::reverse_withholding_on_credit_note(&store, &sink, &ctx, &cn.id, now + 20)).expect("reverse ok");
    assert_eq!(revs.len(), 2);
}
