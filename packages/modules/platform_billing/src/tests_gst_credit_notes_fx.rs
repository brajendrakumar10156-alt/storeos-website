//! Real math & compliance tests for GST `998314`, LUT exports, Rule 46(b) sequence,
//! negative-line IRP credit notes, quotas/overage rates, fee precedence, TDS/LDC & analytics.
#![allow(clippy::expect_used)]

use crate::engine_analytics::normalize_recurring_to_monthly_minor;
use crate::engine_fees_tds::{
    compute_platform_fee_minor, compute_tds_with_ldc, compute_proportional_reversal,
};
use crate::engine_quotas::{compute_overage_charge_minor, resolve_period_window};
use crate::engine_tax_invoice::{
    compute_gst_invoice_bill, format_platform_doc_number, net_credit_note_lines_irp,
};
use crate::models::{PlatformFeeMode, PlatformGstTreatment, ResourceOverageRateSpec};
use crate::models_ledger::{PlatformFeeTierSlab, PlatformLowerDeductionCertDto};
use crate::models_ops::PlatformInvoiceLineSnapshot;
use std::collections::BTreeMap;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise, PlatformLdcId, PlatformPartnerId};
use storeos_mod_common::{BillingInterval, IST_OFFSET_SECS};

#[test]
fn gst_998314_lut_validation_rule46b_and_irp_credit_netting_work() {
    let inv_no = format_platform_doc_number("BIL", "26-27", 42).expect("rule 46b ok");
    assert_eq!(inv_no, "BIL/26-27/0042");
    assert!(inv_no.len() <= 16);

    // Intrastate MH -> MH 18% exclusive on ₹999 (99_900 paise) -> CGST = SGST = 8991
    let intra = compute_gst_invoice_bill(
        CurrencyCode::INR,
        "Mumbai Plan",
        "998314",
        Paise(99_900),
        1_800,
        false,
        PlatformGstTreatment::Regular,
        "27",
        "IN",
        "27",
        None,
        8500,
        1_700_000_000_000,
    )
    .expect("intra ok");
    assert_eq!(intra.taxable_minor, Paise(99_900));
    assert_eq!(intra.cgst_minor, Paise(8_991));
    assert_eq!(intra.sgst_minor, Paise(8_991));
    assert_eq!(intra.igst_minor, Paise::ZERO);
    assert_eq!(intra.total_minor, Paise(117_882));

    // Export WITHOUT valid LUT must fail-closed under SEZ_WOP / OVERSEAS_EXPORT
    let missing_lut = compute_gst_invoice_bill(
        CurrencyCode::USD,
        "Global Plan",
        "998314",
        Paise(2_900), // $29.00
        1_800,
        false,
        PlatformGstTreatment::OverseasExport,
        "27",
        "US",
        "96",
        None,
        8500,
        1_700_000_000_000,
    );
    assert!(matches!(
        missing_lut,
        Err(EngineError::Validation { code: "MISSING_OR_EXPIRED_LUT", .. })
    ));

    // Export WITH active LUT -> 0% GST + INR GSTR-1 equivalent computed via 8500 bps
    let with_lut = compute_gst_invoice_bill(
        CurrencyCode::USD,
        "Global Plan",
        "998314",
        Paise(2_900),
        1_800,
        false,
        PlatformGstTreatment::OverseasExport,
        "27",
        "US",
        "96",
        Some(("AD270426001234", 1_690_000_000_000, 1_750_000_000_000)),
        8500,
        1_700_000_000_000,
    )
    .expect("lut export ok");
    assert_eq!(with_lut.igst_minor, Paise::ZERO);
    assert_eq!(with_lut.total_minor, Paise(2_900));
    assert_eq!(with_lut.inr_equiv_total_paise, Paise(246_500)); // $29 * 85 = ₹2465.00

    // IRP negative-line netting on (sac_code, gst_rate_bps)
    let raw_lines = vec![
        PlatformInvoiceLineSnapshot {
            line_no: 1,
            description: "Growth Seat".into(),
            sac_code: "998314".into(),
            qty: 1,
            unit_minor: 50_000,
            discount_minor: 0,
            taxable_minor: 50_000,
            gst_rate_bps: 1800,
            cgst_minor: 4500,
            sgst_minor: 4500,
            igst_minor: 0,
            line_total_minor: 59_000,
        },
        PlatformInvoiceLineSnapshot {
            line_no: 2,
            description: "Proration Credit".into(),
            sac_code: "998314".into(),
            qty: 1,
            unit_minor: -15_000,
            discount_minor: 0,
            taxable_minor: -15_000,
            gst_rate_bps: 1800,
            cgst_minor: -1350,
            sgst_minor: -1350,
            igst_minor: 0,
            line_total_minor: -17_700,
        },
    ];
    let netted = net_credit_note_lines_irp(&raw_lines).expect("irp net");
    assert_eq!(netted.len(), 1);
    let line0 = netted.first().expect("netted line 0");
    assert_eq!(line0.taxable_minor, 35_000);
    assert_eq!(line0.discount_minor, 15_000);
}

#[test]
fn quota_overage_fee_slabs_tds_ldc_and_mrr_normalization_work() {
    // TZ-aligned IST monthly boundary: 2026-12-31 23:00 UTC is already 2027-01 in IST!
    let ts_ms = 1_798_758_000_000; // check clean rollover in IST
    let (pkey_ist, reset_ist) = resolve_period_window("ai_monthly_builds", ts_ms, IST_OFFSET_SECS).expect("tz");
    let (pkey_utc, _) = resolve_period_window("ai_monthly_builds", ts_ms, 0).expect("utc");
    assert_ne!(pkey_ist, pkey_utc);
    assert!(reset_ist > ts_ms);

    let mut per_cur = BTreeMap::new();
    per_cur.insert("USD".to_string(), 25_i64);
    let spec = ResourceOverageRateSpec {
        block_units: 10,
        default_minor_per_block: 500,
        per_currency_minor: per_cur,
    };
    assert_eq!(compute_overage_charge_minor(&spec, CurrencyCode::USD, 11).expect("2 blocks"), Paise(50));

    // Tiered GMV fee + min cap + floor proportional refund reversal
    let fee = compute_platform_fee_minor(
        PlatformFeeMode::TieredGmv,
        Paise(100_000),
        1,
        0,
        Paise::ZERO,
        Some(Paise(500)),
        Some(Paise(5_000)),
        &[PlatformFeeTierSlab {
            up_to_minor: Some(200_000),
            fee_bps: 150,
            flat_minor: 0,
        }],
    )
    .expect("fee");
    assert_eq!(fee, Paise(1_500));

    let (rev_fee, rev_share) = compute_proportional_reversal(1_500, 7_000, 50_000, 100_000).expect("rev");
    assert_eq!((rev_fee, rev_share), (750, 3_500));

    // TDS 194-O with partial LDC remaining limit (₹1000 left out of ₹5000 payout)
    let ldc = PlatformLowerDeductionCertDto {
        id: PlatformLdcId::new(),
        partner_id: PlatformPartnerId::new(),
        fy_label: "26-27".into(),
        certificate_no: "LDC001".into(),
        tds_section: "194O".into(),
        concessional_rate_bps: 10, // 0.1%
        limit_minor: Paise(500_000),
        utilized_minor: Paise(400_000), // ₹1,000 (= 100_000 paise) left
        valid_from_ms: 1_700_000_000_000,
        valid_until_ms: 1_800_000_000_000,
        version: 1,
    };
    let tds = compute_tds_with_ldc(
        Paise(500_000), // ₹5,000 gross payout
        Paise::ZERO,    // already crossed FY threshold
        Paise::ZERO,
        true,
        100, // 1% std
        500, // 5% no-PAN
        Some(&ldc),
        1_750_000_000_000,
    )
    .expect("tds");
    // ₹1,000 at 0.1% = 100 paise; remaining ₹4,000 at 1% = 4,000 paise => total 4,100 paise
    assert_eq!(tds.tds_minor, Paise(4_100));
    assert_eq!(tds.ldc_utilized_delta_minor, Paise(100_000));

    // Zero-float MRR normalization
    assert_eq!(
        normalize_recurring_to_monthly_minor(Paise(1_200_000), BillingInterval::Year, 1).expect("mrr"),
        Paise(100_000)
    );
}
