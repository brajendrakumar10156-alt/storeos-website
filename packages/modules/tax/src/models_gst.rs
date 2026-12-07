//! India GST, Treatment, Invoice, Credit Note, Exemption & Tax Identifier DTOs (`storeos-tax`).

use crate::models::{RoundingMode, ShippingTaxStrategy};
pub use crate::models_gst_invoice::{
    GstCreditNoteDto, GstInvoiceDto, GstInvoiceLineDto, HsnSummaryEntry, PartyAddressSnapshot,
    RecordedShareCreditLine,
};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CompanyId, CustomerId, SellerId, ShopId, TaxExemptionCertId, TaxGstinProfileId,
    TaxIdentifierId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GstMode {
    ZeroGst,
    #[default]
    MrpInclusive,
    ExclusiveB2B,
    Composition,
}

impl GstMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroGst => "ZERO_GST",
            Self::MrpInclusive => "MRP_INCLUSIVE",
            Self::ExclusiveB2B => "EXCLUSIVE_B2B",
            Self::Composition => "COMPOSITION",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, storeos_kernel::types::EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ZERO_GST" => Ok(Self::ZeroGst),
            "MRP_INCLUSIVE" => Ok(Self::MrpInclusive),
            "EXCLUSIVE_B2B" => Ok(Self::ExclusiveB2B),
            "COMPOSITION" => Ok(Self::Composition),
            other => Err(storeos_kernel::types::EngineError::Validation {
                code: "INVALID_GST_MODE",
                message: format!("Unknown gst_mode '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GstTreatment {
    #[default]
    Unregistered,
    Consumer,
    RegisteredRegular,
    Composition,
    Sez,
    Overseas,
    DeemedExport,
    UinHolders,
}

impl GstTreatment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unregistered => "UNREGISTERED",
            Self::Consumer => "CONSUMER",
            Self::RegisteredRegular => "REGISTERED_REGULAR",
            Self::Composition => "COMPOSITION",
            Self::Sez => "SEZ",
            Self::Overseas => "OVERSEAS",
            Self::DeemedExport => "DEEMED_EXPORT",
            Self::UinHolders => "UIN_HOLDERS",
        }
    }

    pub const fn requires_gstin(self) -> bool {
        matches!(
            self,
            Self::RegisteredRegular
                | Self::Composition
                | Self::Sez
                | Self::DeemedExport
                | Self::UinHolders
        )
    }

    pub fn parse(raw: &str) -> Result<Self, storeos_kernel::types::EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "UNREGISTERED" => Ok(Self::Unregistered),
            "CONSUMER" => Ok(Self::Consumer),
            "REGISTERED_REGULAR" => Ok(Self::RegisteredRegular),
            "COMPOSITION" => Ok(Self::Composition),
            "SEZ" => Ok(Self::Sez),
            "OVERSEAS" => Ok(Self::Overseas),
            "DEEMED_EXPORT" => Ok(Self::DeemedExport),
            "UIN_HOLDERS" => Ok(Self::UinHolders),
            other => Err(storeos_kernel::types::EngineError::Validation {
                code: "INVALID_GST_TREATMENT",
                message: format!("Unknown GST treatment '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxSupplyType {
    ZeroTax,
    IntrastateCgstSgst,
    InterstateIgst,
    ReverseChargeCgstSgst,
    ReverseChargeIgst,
    ExportWp,
    ExportWopLut,
    SezWp,
    SezWopLut,
    CompositionZeroTax,
}

impl TaxSupplyType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroTax => "ZERO_TAX",
            Self::IntrastateCgstSgst => "INTRASTATE_CGST_SGST",
            Self::InterstateIgst => "INTERSTATE_IGST",
            Self::ReverseChargeCgstSgst => "REVERSE_CHARGE_CGST_SGST",
            Self::ReverseChargeIgst => "REVERSE_CHARGE_IGST",
            Self::ExportWp => "EXPORT_WP",
            Self::ExportWopLut => "EXPORT_WOP_LUT",
            Self::SezWp => "SEZ_WP",
            Self::SezWopLut => "SEZ_WOP_LUT",
            Self::CompositionZeroTax => "COMPOSITION_ZERO_TAX",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DocumentKind {
    TaxInvoice,
    BillOfSupply,
    InvoiceCumBillOfSupply,
    SelfInvoice,
}

impl DocumentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TaxInvoice => "TAX_INVOICE",
            Self::BillOfSupply => "BILL_OF_SUPPLY",
            Self::InvoiceCumBillOfSupply => "INVOICE_CUM_BILL_OF_SUPPLY",
            Self::SelfInvoice => "SELF_INVOICE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GstrSection {
    B2b,
    B2cl,
    B2cs,
    Expwp,
    Expwop,
    Sezwp,
    Sezwop,
    Cdnr,
    Cdnur,
    Eco95,
    NilExemptNongst,
}

impl GstrSection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::B2b => "B2B",
            Self::B2cl => "B2CL",
            Self::B2cs => "B2CS",
            Self::Expwp => "EXPWP",
            Self::Expwop => "EXPWOP",
            Self::Sezwp => "SEZWP",
            Self::Sezwop => "SEZWOP",
            Self::Cdnr => "CDNR",
            Self::Cdnur => "CDNUR",
            Self::Eco95 => "ECO_9_5",
            Self::NilExemptNongst => "NIL_EXEMPT_NONGST",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NoteKind {
    #[default]
    CreditNote,
    DebitNote,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AdjustmentKind {
    #[default]
    Standard,
    PriceAdjustment,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IrnStatus {
    #[default]
    NotApplicable,
    Pending,
    Generated,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IdentifierOwnerKind {
    Customer,
    Company,
    Seller,
    CartOverride,
    OrderSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxIdentifierKind {
    Gstin,
    PanNumber,
    TanNumber,
    VatId,
    Uin,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VerificationStatus {
    #[default]
    Unverified,
    Verified,
    Rejected,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExemptionStatus {
    #[default]
    Pending,
    Verified,
    Expired,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxConfigDto {
    pub shop_id: ShopId,
    pub gst_mode: GstMode,
    pub composition_rate_ppm: i64,
    pub default_gstin_profile_id: Option<TaxGstinProfileId>,
    pub seller_state_code: Option<String>,
    pub annual_turnover_minor: i64,
    pub eway_threshold_minor: i64,
    pub einvoice_turnover_threshold_minor: i64,
    pub require_verified_gstin: bool,
    pub enable_tcs_tds: bool,
    pub b2cl_threshold_minor: i64,
    pub rounding_mode: RoundingMode,
    pub cash_rounding_interval_minor: i64,
    pub shipping_tax_strategy: ShippingTaxStrategy,
    pub fixed_shipping_tax_bps: i64,
    pub shipping_sac_code: String,
    pub seller_upi_vpa: Option<String>,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxGstinProfileDto {
    pub id: TaxGstinProfileId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub location_id: Option<String>,
    pub gstin: String,
    pub pan_number: String,
    pub legal_name: String,
    pub trade_name: Option<String>,
    pub address_line_1: String,
    pub address_line_2: Option<String>,
    pub city: String,
    pub pincode: String,
    pub state_code: String,
    pub lut_number: Option<String>,
    pub lut_valid_from_ms: Option<i64>,
    pub lut_valid_to_ms: Option<i64>,
    pub fiscal_year: String,
    pub invoice_prefix: String,
    pub credit_note_prefix: String,
    pub next_invoice_seq: i64,
    pub next_cn_seq: i64,
    pub is_active: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxIdentifierDto {
    pub id: TaxIdentifierId,
    pub shop_id: ShopId,
    pub owner_kind: IdentifierOwnerKind,
    pub owner_id: String,
    pub identifier_kind: TaxIdentifierKind,
    pub value_masked: String,
    pub country_code: String,
    pub state_code: Option<String>,
    pub gst_category: GstTreatment,
    pub verification_status: VerificationStatus,
    pub is_frozen: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExemptionItemOverride {
    pub item_id: String,
    pub is_exempt: bool,
    pub reason_code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaxExemptionCertDto {
    pub id: TaxExemptionCertId,
    pub shop_id: ShopId,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub country_code: String,
    pub state_code: Option<String>,
    pub reason_code: String,
    pub certificate_number: String,
    pub status: ExemptionStatus,
    pub valid_from_ms: i64,
    pub expires_at_ms: Option<i64>,
    pub item_overrides: Vec<ExemptionItemOverride>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}
