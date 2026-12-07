//! Regression tests for OCC atomic rollback, MRP-inclusive NIC v1.1 UnitPrice,
//! ExportWopLut ExpDtls & unbounded >5000 row XLSX exports (`storeos-tax`).
#![allow(clippy::expect_used)]

use crate::ca_workbook::build_ca_xlsx_workbook;
use crate::einvoice::build_nic_einvoice_json_v1_1;
use crate::gst_service::GstService;
use crate::migrations::apply_migrations;
use crate::models_gst::{
    DocumentKind, GstInvoiceDto, GstMode, GstTreatment, GstrSection, IrnStatus, TaxSupplyType,
};
use crate::models_gst_inputs::{GenerateGstInvoiceInput, Gstr3bSummaryDto};
use crate::test_sqlite::{owner_ctx, RealSqliteStore, RecordingEventSink};
use crate::tests_review_gst_occ::{review_inv_line, review_party, setup_review_gst};
use futures::executor::block_on;
use rusqlite::params;
use serde_json::{Map, Value};
use std::cell::Cell;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{BoxLocal, EngineError, OrderId, ShopId};

struct RaceSqlStore<'a> {
    inner: &'a RealSqliteStore,
    race_sql: Cell<Option<&'a str>>,
}

impl SqlStore for RaceSqlStore<'_> {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        self.inner.query_all(sql, params)
    }
    fn query_one_opt<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, Option<Map<String, Value>>> {
        self.inner.query_one_opt(sql, params)
    }
    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        if let Some(sql) = self.race_sql.take() {
            let conn = self.inner.conn.borrow();
            conn.execute_batch(sql).expect("inject concurrent update");
        }
        self.inner.exec_batch_atomic(stmts)
    }
    fn current_bookmark(&self) -> Option<String> {
        self.inner.current_bookmark()
    }
}

#[test]
fn occ_atomic_rollback_and_mrp_einvoice_expdtls_unbounded_xlsx() {
    let store = RealSqliteStore::new();
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let ctx = owner_ctx(shop.clone());
    let now = 1_760_000_000_000_i64;
    block_on(apply_migrations(&store, now)).expect("migrations");
    let prof_id = setup_review_gst(&store, &sink, &shop, GstMode::MrpInclusive, false, false, now);

    // Concurrent GSTIN profile version bump MUST abort & leave 0 invoices and 0 new outbox events
    let outbox_before: i64 = store.conn.borrow().query_row(
        "SELECT COUNT(*) FROM outbox_events WHERE shop_id = ?1",
        params![shop.as_str()],
        |r| r.get(0),
    ).expect("outbox");
    let race_store = RaceSqlStore {
        inner: &store,
        race_sql: Cell::new(Some("UPDATE tax_gstin_profiles SET version = version + 1")),
    };
    let occ_res = block_on(GstService::generate_gst_invoice(
        &race_store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "29".to_string(), buyer_gstin: Some("29ABCDE1234F1ZW".to_string()),
            buyer_gst_category: GstTreatment::RegisteredRegular,
            buyer_snapshot: review_party("Buyer KA", "29", Some("29ABCDE1234F1ZW"), "IN"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![review_inv_line("l1", "610910", 1, 118_000, 180_000, false)],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 5,
    ));
    assert!(matches!(occ_res, Err(EngineError::Conflict { .. })));
    assert_eq!(store.count_rows("gst_invoices", &shop), 0);
    let outbox_after: i64 = store.conn.borrow().query_row(
        "SELECT COUNT(*) FROM outbox_events WHERE shop_id = ?1",
        params![shop.as_str()],
        |r| r.get(0),
    ).expect("outbox after");
    assert_eq!(outbox_after, outbox_before);

    // MrpInclusive NIC JSON on ExportWp (taxable 18%) strips to ex-GST UnitPrice (1000.00) & emits ExpDtls!
    let (mrp_inv, mrp_lines) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "96".to_string(), buyer_gstin: None,
            buyer_gst_category: GstTreatment::Overseas,
            buyer_snapshot: review_party("Foreign Corp", "96", None, "US"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: false,
            lines: vec![review_inv_line("l1", "610910", 1, 118_000, 180_000, false)],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 10,
    )).expect("exp mrp inv");
    assert_eq!(mrp_inv.supply_type, TaxSupplyType::ExportWp);
    let nic = build_nic_einvoice_json_v1_1(&mrp_inv, &mrp_lines, &[]).expect("nic json");
    assert!(nic.get("ExpDtls").is_some_and(|v| !v.is_null()));
    let item0_price = nic
        .get("ItemList")
        .and_then(|l| l.get(0))
        .and_then(|i| i.get("UnitPrice"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    assert!((item0_price - 1000.0).abs() < 0.01, "Expected ex-GST 1000.00, got {item0_price}");

    // ExportWopLut also emits ExpDtls
    let (lut_inv, lut_lines) = block_on(GstService::generate_gst_invoice(
        &store, &sink, &ctx,
        GenerateGstInvoiceInput {
            order_id: OrderId::new(), gstin_profile_id: prof_id.clone(), invoice_number_override: None,
            place_of_supply_state_code: "96".to_string(), buyer_gstin: None,
            buyer_gst_category: GstTreatment::Overseas,
            buyer_snapshot: review_party("Foreign LUT", "96", None, "US"),
            dispatch_snapshot: None, ship_snapshot: None, is_reverse_charge: false,
            is_self_invoice: false, prefer_lut_wop: true,
            lines: vec![review_inv_line("l2", "610910", 1, 100_000, 180_000, false)],
            shipping_charge_minor: 0, is_paid: true,
        },
        now + 11,
    )).expect("exp lut inv");
    assert_eq!(lut_inv.supply_type, TaxSupplyType::ExportWopLut);
    let nic_lut = build_nic_einvoice_json_v1_1(&lut_inv, &lut_lines, &[]).expect("nic lut");
    assert!(nic_lut.get("ExpDtls").is_some_and(|v| !v.is_null()));

    // Unbounded XLSX workbook handles > 5_000 rows cleanly
    let base_inv = GstInvoiceDto {
        id: mrp_inv.id, shop_id: shop, order_id: mrp_inv.order_id, gstin_profile_id: prof_id,
        seller_id: None, fiscal_year: "2025-26".to_string(), invoice_number: "INV/25-26/0001".to_string(),
        document_kind: DocumentKind::TaxInvoice, supply_type: TaxSupplyType::ExportWopLut,
        gst_mode: GstMode::MrpInclusive, gstr_section: GstrSection::Expwop,
        is_reverse_charge: false, is_lut_wop: true, seller_gstin: Some("27ABCDE1234F1Z0".to_string()),
        seller_state_code: "27".to_string(), buyer_gstin: None, buyer_pan_number_masked: None,
        buyer_state_code: "96".to_string(), buyer_gst_category: GstTreatment::Overseas,
        seller_snapshot: mrp_inv.seller_snapshot, buyer_snapshot: mrp_inv.buyer_snapshot,
        dispatch_snapshot: None, ship_snapshot: None, export_snapshot: None,
        taxable_minor: 100_000, cgst_minor: 0, sgst_minor: 0, igst_minor: 0, cess_minor: 0,
        tcs_minor: 0, tds_minor: 0, round_off_minor: 0, total_minor: 100_000,
        requires_eway_bill: false, requires_einvoice: false, irn_status: IrnStatus::NotApplicable,
        irn: None, ack_no: None, ack_dt: None, signed_qr_code: None, einvoice_payload: None,
        hsn_summary: Vec::new(), upi_qr_payload: None, is_frozen: true,
        status: "ISSUED".to_string(), issued_at_ms: now,
    };
    let invs_5005: Vec<GstInvoiceDto> = (0..5_005_i64)
        .map(|i| GstInvoiceDto { invoice_number: format!("INV/{i:05}"), ..base_inv.clone() })
        .collect();
    let gstr3b = Gstr3bSummaryDto {
        outward_taxable_minor: 0, net_cgst_minor: 0, net_sgst_minor: 0,
        net_igst_minor: 0, net_cess_minor: 0, total_tcs_minor: 0, total_tds_minor: 0,
    };
    let xlsx_5000 = build_ca_xlsx_workbook(
        invs_5005.get(..5_000).expect("slice 5000"),
        &[],
        &[],
        &gstr3b,
        &[],
    )
    .expect("5000");
    let xlsx_5005 = build_ca_xlsx_workbook(&invs_5005, &[], &[], &gstr3b, &[]).expect("5005");
    assert!(xlsx_5005.len() > xlsx_5000.len());
}
