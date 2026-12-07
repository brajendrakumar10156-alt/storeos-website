//! GST Invoice, Invoice Line, HSN Summary & Credit/Debit Note DTOs (`storeos-tax`).

use crate::models_gst::{AdjustmentKind, DocumentKind, GstMode, GstTreatment, GstrSection, IrnStatus, NoteKind, TaxSupplyType};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{GstCreditNoteId, GstInvoiceId, GstInvoiceLineId, OrderId, SellerId, ShopId, TaxGstinProfileId};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PartyAddressSnapshot {
    pub legal_name: String,
    pub trade_name: Option<String>,
    pub gstin: Option<String>,
    pub state_code: String,
    pub address_line_1: String,
    pub address_line_2: Option<String>,
    pub city: String,
    pub pincode: String,
    pub country_code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HsnSummaryEntry {
    pub hsn_code: String,
    pub is_service: bool,
    pub gst_rate_ppm: i64,
    pub total_qty: i64,
    pub taxable_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GstInvoiceLineDto {
    pub id: GstInvoiceLineId,
    pub gst_invoice_id: GstInvoiceId,
    pub source_line_id: String,
    pub sku: String,
    pub title: String,
    pub hsn_code: String,
    pub is_service: bool,
    pub is_eco_9_5: bool,
    pub uqc: String,
    pub qty: i64,
    pub unit_price_minor: i64,
    pub discount_minor: i64,
    #[serde(default)]
    pub spv_pretaxed_offset_minor: i64,
    pub taxable_minor: i64,
    pub gst_rate_ppm: i64,
    pub cess_ppm: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
    pub line_total_minor: i64,
    pub gstr_section: GstrSection,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GstInvoiceDto {
    pub id: GstInvoiceId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub gstin_profile_id: TaxGstinProfileId,
    pub seller_id: Option<SellerId>,
    pub fiscal_year: String,
    pub invoice_number: String,
    pub document_kind: DocumentKind,
    pub supply_type: TaxSupplyType,
    pub gst_mode: GstMode,
    pub gstr_section: GstrSection,
    pub is_reverse_charge: bool,
    pub is_lut_wop: bool,
    pub seller_gstin: Option<String>,
    pub seller_state_code: String,
    pub buyer_gstin: Option<String>,
    pub buyer_pan_number_masked: Option<String>,
    pub buyer_state_code: String,
    pub buyer_gst_category: GstTreatment,
    pub seller_snapshot: PartyAddressSnapshot,
    pub buyer_snapshot: PartyAddressSnapshot,
    pub dispatch_snapshot: Option<PartyAddressSnapshot>,
    pub ship_snapshot: Option<PartyAddressSnapshot>,
    pub export_snapshot: Option<serde_json::Value>,
    pub taxable_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
    pub tcs_minor: i64,
    pub tds_minor: i64,
    pub round_off_minor: i64,
    pub total_minor: i64,
    pub requires_eway_bill: bool,
    pub requires_einvoice: bool,
    pub irn_status: IrnStatus,
    pub irn: Option<String>,
    pub ack_no: Option<String>,
    pub ack_dt: Option<String>,
    pub signed_qr_code: Option<String>,
    pub einvoice_payload: Option<serde_json::Value>,
    pub hsn_summary: Vec<HsnSummaryEntry>,
    pub upi_qr_payload: Option<String>,
    pub is_frozen: bool,
    pub status: String,
    pub issued_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordedShareCreditLine {
    pub original_tax_line_id: Option<String>,
    pub source_line_id: String,
    pub hsn_code: String,
    pub taxable_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GstCreditNoteDto {
    pub id: GstCreditNoteId,
    pub shop_id: ShopId,
    pub refund_id: String,
    pub original_invoice_id: GstInvoiceId,
    pub note_kind: NoteKind,
    pub adjustment_kind: AdjustmentKind,
    pub note_number: String,
    pub gstr_section: GstrSection,
    pub reason: String,
    pub buyer_gstin: Option<String>,
    pub buyer_state_code: String,
    pub taxable_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
    pub round_off_minor: i64,
    pub total_minor: i64,
    pub hsn_summary: Vec<HsnSummaryEntry>,
    pub recorded_share_lines: Vec<RecordedShareCreditLine>,
    pub irn: Option<String>,
    pub issued_at_ms: i64,
}
