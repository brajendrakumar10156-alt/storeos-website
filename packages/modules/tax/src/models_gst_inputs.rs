//! India GST Config, GSTIN Profile, E-Waybill, TDS/TCS Withholding & CA Export DTOs (`storeos-tax`).

use crate::models::{RoundingMode, ShippingTaxStrategy};
use crate::models_gst::{
    AdjustmentKind, ExemptionItemOverride, ExemptionStatus, GstMode, GstTreatment,
    IdentifierOwnerKind, NoteKind, PartyAddressSnapshot, TaxIdentifierKind, VerificationStatus,
};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CaExportBatchId, CompanyId, CustomerId, EwayBillId, GstCreditNoteId, GstInvoiceId,
    LowerDeductionCertId, OrderId, SellerId, ShopId, TaxExemptionCertId, TaxGstinProfileId,
    TaxWithholdingEntryId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EwayTransactionType {
    Regular,
    BillToShipTo,
    BillFromDispatchFrom,
    Combination,
}

impl EwayTransactionType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "REGULAR",
            Self::BillToShipTo => "BILL_TO_SHIP_TO",
            Self::BillFromDispatchFrom => "BILL_FROM_DISPATCH_FROM",
            Self::Combination => "COMBINATION",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WithholdingBaseKind {
    GrossTotal,
    NetTotal,
}

impl WithholdingBaseKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GrossTotal => "GROSS_TOTAL",
            Self::NetTotal => "NET_TOTAL",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WithholdingStatus {
    UnderWithheld,
    Settled,
    OverWithheld,
    Reversed,
}

impl WithholdingStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnderWithheld => "UNDER_WITHHELD",
            Self::Settled => "SETTLED",
            Self::OverWithheld => "OVER_WITHHELD",
            Self::Reversed => "REVERSED",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WithholdingRuleConfig {
    pub section_code: String,
    pub threshold_minor: i64,
    pub rate_ppm: i64,
    pub no_pan_rate_ppm: i64,
    pub only_on_excess: bool,
    pub base_includes_gst: bool,
    pub add_to_invoice_total: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EwayBillDto {
    pub id: EwayBillId,
    pub shop_id: ShopId,
    pub gst_invoice_id: GstInvoiceId,
    pub transaction_type: EwayTransactionType,
    pub dispatch_pincode: String,
    pub delivery_pincode: String,
    pub distance_km: i64,
    pub transporter_id: Option<String>,
    pub vehicle_no: Option<String>,
    pub ewb_number: Option<String>,
    pub ewb_valid_until_ms: Option<i64>,
    pub status: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LowerDeductionCertDto {
    pub id: LowerDeductionCertId,
    pub shop_id: ShopId,
    pub pan_number_masked: String,
    pub section_code: String,
    pub certificate_no: String,
    pub reduced_rate_ppm: i64,
    pub limit_minor: i64,
    pub utilized_minor: i64,
    pub valid_from_ms: i64,
    pub valid_to_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaxWithholdingEntryDto {
    pub id: TaxWithholdingEntryId,
    pub shop_id: ShopId,
    pub financial_year: String,
    pub gst_invoice_id: Option<GstInvoiceId>,
    pub credit_note_id: Option<GstCreditNoteId>,
    pub pan_number_masked: String,
    pub section_code: String,
    pub base_kind: WithholdingBaseKind,
    pub taxable_base_minor: i64,
    pub withheld_minor: i64,
    pub status: WithholdingStatus,
    pub ldc_id: Option<LowerDeductionCertId>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gstr3bSummaryDto {
    pub outward_taxable_minor: i64,
    pub net_cgst_minor: i64,
    pub net_sgst_minor: i64,
    pub net_igst_minor: i64,
    pub net_cess_minor: i64,
    pub total_tcs_minor: i64,
    pub total_tds_minor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaMonthlyPackDto {
    pub batch_id: CaExportBatchId,
    pub period_yyyymm: String,
    pub b2b_count: usize,
    pub b2cl_count: usize,
    pub b2cs_count: usize,
    pub exp_count: usize,
    pub sez_count: usize,
    pub cdnr_count: usize,
    pub cdnur_count: usize,
    pub gstr3b: Gstr3bSummaryDto,
    pub gstr1_portal_json: serde_json::Value,
    pub tally_safe_csv: String,
    pub tally_safe_xml: String,
    pub workbook_xlsx_bytes: Vec<u8>,
    pub payload_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveTaxConfigInput {
    pub gst_mode: GstMode,
    #[serde(default)]
    pub composition_rate_ppm: i64,
    pub default_gstin_profile_id: Option<TaxGstinProfileId>,
    pub seller_state_code: Option<String>,
    #[serde(default)]
    pub annual_turnover_minor: i64,
    #[serde(default = "default_eway_threshold")]
    pub eway_threshold_minor: i64,
    #[serde(default = "default_einvoice_threshold")]
    pub einvoice_turnover_threshold_minor: i64,
    #[serde(default)]
    pub require_verified_gstin: bool,
    #[serde(default)]
    pub enable_tcs_tds: bool,
    #[serde(default = "default_b2cl_threshold")]
    pub b2cl_threshold_minor: i64,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
    #[serde(default)]
    pub cash_rounding_interval_minor: i64,
    #[serde(default)]
    pub shipping_tax_strategy: ShippingTaxStrategy,
    #[serde(default)]
    pub fixed_shipping_tax_bps: i64,
    #[serde(default = "default_shipping_sac")]
    pub shipping_sac_code: String,
    pub seller_upi_vpa: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertGstinProfileInput {
    pub seller_id: Option<SellerId>,
    pub location_id: Option<String>,
    pub gstin: String,
    pub legal_name: String,
    pub trade_name: Option<String>,
    pub address_line_1: String,
    pub address_line_2: Option<String>,
    pub city: String,
    pub pincode: String,
    pub lut_number: Option<String>,
    pub lut_valid_from_ms: Option<i64>,
    pub lut_valid_to_ms: Option<i64>,
    pub fiscal_year: String,
    #[serde(default = "default_inv_prefix")]
    pub invoice_prefix: String,
    #[serde(default = "default_cn_prefix")]
    pub credit_note_prefix: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GstInvoiceLineInput {
    pub source_line_id: String,
    pub sku: String,
    pub title: String,
    pub hsn_code: String,
    #[serde(default = "default_uqc")]
    pub uqc: String,
    pub qty: i64,
    pub unit_price_minor: i64,
    #[serde(default)]
    pub discount_minor: i64,
    pub gst_rate_ppm: i64,
    #[serde(default)]
    pub cess_ppm: i64,
    #[serde(default)]
    pub is_eco_9_5: bool,
    #[serde(default)]
    pub is_exempt_or_nil: bool,
    #[serde(default)]
    pub spv_pretaxed_offset_minor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenerateGstInvoiceInput {
    pub order_id: OrderId,
    pub gstin_profile_id: TaxGstinProfileId,
    pub invoice_number_override: Option<String>,
    pub place_of_supply_state_code: String,
    pub buyer_gstin: Option<String>,
    pub buyer_gst_category: GstTreatment,
    pub buyer_snapshot: PartyAddressSnapshot,
    pub dispatch_snapshot: Option<PartyAddressSnapshot>,
    pub ship_snapshot: Option<PartyAddressSnapshot>,
    pub is_reverse_charge: bool,
    #[serde(default)]
    pub is_self_invoice: bool,
    #[serde(default)]
    pub prefer_lut_wop: bool,
    pub lines: Vec<GstInvoiceLineInput>,
    #[serde(default)]
    pub shipping_charge_minor: i64,
    #[serde(default)]
    pub is_paid: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssueCreditOrDebitNoteInput {
    pub refund_id: String,
    pub original_invoice_id: GstInvoiceId,
    #[serde(default)]
    pub note_kind: NoteKind,
    #[serde(default)]
    pub adjustment_kind: AdjustmentKind,
    pub note_number_override: Option<String>,
    pub reason: String,
    pub portion_numerator_minor: i64,
    pub portion_denominator_minor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertTaxIdentifierInput {
    pub owner_kind: IdentifierOwnerKind,
    pub owner_id: String,
    pub identifier_kind: TaxIdentifierKind,
    pub raw_value: String,
    pub country_code: String,
    pub state_code: Option<String>,
    pub gst_category: GstTreatment,
    #[serde(default)]
    pub verification_status: VerificationStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTaxExemptionCertInput {
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub country_code: String,
    pub state_code: Option<String>,
    pub reason_code: String,
    pub certificate_number: String,
    pub valid_from_ms: i64,
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub item_overrides: Vec<ExemptionItemOverride>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewTaxExemptionCertInput {
    pub cert_id: TaxExemptionCertId,
    pub expected_version: i64,
    pub status: ExemptionStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateEwayBillInput {
    pub gst_invoice_id: GstInvoiceId,
    pub transaction_type: EwayTransactionType,
    pub dispatch_pincode: String,
    pub delivery_pincode: String,
    pub distance_km: i64,
    pub transporter_id: Option<String>,
    pub vehicle_no: Option<String>,
    #[serde(default)]
    pub generate_by_irn: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HsnGstRateDiscount {
    pub hsn_code: String,
    pub gst_rate_ppm: i64,
    pub discount_minor: i64,
}

const fn default_eway_threshold() -> i64 {
    5_000_000
}
const fn default_einvoice_threshold() -> i64 {
    5_000_000_000
}
const fn default_b2cl_threshold() -> i64 {
    10_000_000
}
fn default_shipping_sac() -> String {
    "996812".to_string()
}
fn default_inv_prefix() -> String {
    "INV".to_string()
}
fn default_cn_prefix() -> String {
    "CN".to_string()
}
fn default_uqc() -> String {
    "NOS".to_string()
}
