//! D1/SQLite row decoders for India GST configs, profiles, identifiers, exemptions,
//! self-contained GST invoices, lines & credit/debit notes (`storeos-tax`).

use crate::decoders::decode_json_typed;
use crate::models::{RoundingMode, ShippingTaxStrategy};
use crate::models_gst::{
    AdjustmentKind, DocumentKind, ExemptionItemOverride, ExemptionStatus, GstCreditNoteDto,
    GstInvoiceDto, GstInvoiceLineDto, GstMode, GstTreatment, GstrSection, HsnSummaryEntry,
    IdentifierOwnerKind, IrnStatus, NoteKind, PartyAddressSnapshot, RecordedShareCreditLine,
    TaxConfigDto, TaxExemptionCertDto, TaxGstinProfileDto, TaxIdentifierDto, TaxIdentifierKind,
    TaxSupplyType, VerificationStatus,
};
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::rows::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_str, row_typed_id,
};

pub fn decode_tax_config_row(r: &Map<String, Value>) -> Result<TaxConfigDto, EngineError> {
    Ok(TaxConfigDto {
        shop_id: row_typed_id(r, "shop_id")?,
        gst_mode: GstMode::parse(&row_str(r, "gst_mode")?)?,
        composition_rate_ppm: row_i64(r, "composition_rate_ppm")?,
        default_gstin_profile_id: row_opt_typed_id(r, "default_gstin_profile_id")?,
        seller_state_code: row_opt_str(r, "seller_state_code"),
        annual_turnover_minor: row_i64(r, "annual_turnover_minor")?,
        eway_threshold_minor: row_i64(r, "eway_threshold_minor")?,
        einvoice_turnover_threshold_minor: row_i64(r, "einvoice_turnover_threshold_minor")?,
        require_verified_gstin: row_bool(r, "require_verified_gstin")?,
        enable_tcs_tds: row_bool(r, "enable_tcs_tds")?,
        b2cl_threshold_minor: row_i64(r, "b2cl_threshold_minor")?,
        rounding_mode: RoundingMode::parse(&row_str(r, "rounding_mode")?)?,
        cash_rounding_interval_minor: row_i64(r, "cash_rounding_interval_minor")?,
        shipping_tax_strategy: ShippingTaxStrategy::parse(&row_str(r, "shipping_tax_strategy")?)?,
        fixed_shipping_tax_bps: row_i64(r, "fixed_shipping_tax_bps")?,
        shipping_sac_code: row_str(r, "shipping_sac_code")?,
        seller_upi_vpa: row_opt_str(r, "seller_upi_vpa"),
        version: row_i64(r, "version")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_gstin_profile_row(r: &Map<String, Value>) -> Result<TaxGstinProfileDto, EngineError> {
    Ok(TaxGstinProfileDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        location_id: row_opt_str(r, "location_id"),
        gstin: row_str(r, "gstin")?,
        pan_number: row_str(r, "pan_number")?,
        legal_name: row_str(r, "legal_name")?,
        trade_name: row_opt_str(r, "trade_name"),
        address_line_1: row_str(r, "address_line_1")?,
        address_line_2: row_opt_str(r, "address_line_2"),
        city: row_str(r, "city")?,
        pincode: row_str(r, "pincode")?,
        state_code: row_str(r, "state_code")?,
        lut_number: row_opt_str(r, "lut_number"),
        lut_valid_from_ms: row_opt_i64(r, "lut_valid_from_ms"),
        lut_valid_to_ms: row_opt_i64(r, "lut_valid_to_ms"),
        fiscal_year: row_str(r, "fiscal_year")?,
        invoice_prefix: row_str(r, "invoice_prefix")?,
        credit_note_prefix: row_str(r, "credit_note_prefix")?,
        next_invoice_seq: row_i64(r, "next_invoice_seq")?,
        next_cn_seq: row_i64(r, "next_cn_seq")?,
        is_active: row_bool(r, "is_active")?,
        version: row_i64(r, "version")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_tax_identifier_row(r: &Map<String, Value>) -> Result<TaxIdentifierDto, EngineError> {
    let owner_kind = match row_str(r, "owner_kind")?.as_str() {
        "CUSTOMER" => IdentifierOwnerKind::Customer,
        "COMPANY" => IdentifierOwnerKind::Company,
        "SELLER" => IdentifierOwnerKind::Seller,
        "CART_OVERRIDE" => IdentifierOwnerKind::CartOverride,
        "ORDER_SNAPSHOT" => IdentifierOwnerKind::OrderSnapshot,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_IDENTIFIER_OWNER",
                message: format!("Unknown identifier owner_kind '{other}'"),
            });
        }
    };
    let identifier_kind = match row_str(r, "identifier_kind")?.as_str() {
        "GSTIN" => TaxIdentifierKind::Gstin,
        "PAN_NUMBER" => TaxIdentifierKind::PanNumber,
        "TAN_NUMBER" => TaxIdentifierKind::TanNumber,
        "VAT_ID" => TaxIdentifierKind::VatId,
        "UIN" => TaxIdentifierKind::Uin,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_IDENTIFIER_KIND",
                message: format!("Unknown identifier_kind '{other}'"),
            });
        }
    };
    let verification_status = match row_str(r, "verification_status")?.as_str() {
        "UNVERIFIED" => VerificationStatus::Unverified,
        "VERIFIED" => VerificationStatus::Verified,
        "REJECTED" => VerificationStatus::Rejected,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_VERIFICATION_STATUS",
                message: format!("Unknown verification_status '{other}'"),
            });
        }
    };
    Ok(TaxIdentifierDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        owner_kind,
        owner_id: row_str(r, "owner_id")?,
        identifier_kind,
        value_masked: row_str(r, "value_masked")?,
        country_code: row_str(r, "country_code")?,
        state_code: row_opt_str(r, "state_code"),
        gst_category: GstTreatment::parse(&row_str(r, "gst_category")?)?,
        verification_status,
        is_frozen: row_bool(r, "is_frozen")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_exemption_cert_row(r: &Map<String, Value>) -> Result<TaxExemptionCertDto, EngineError> {
    let status = match row_str(r, "status")?.as_str() {
        "PENDING" => ExemptionStatus::Pending,
        "VERIFIED" => ExemptionStatus::Verified,
        "EXPIRED" => ExemptionStatus::Expired,
        "REVOKED" => ExemptionStatus::Revoked,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_EXEMPTION_STATUS",
                message: format!("Unknown exemption status '{other}'"),
            });
        }
    };
    let overrides: Vec<ExemptionItemOverride> =
        decode_json_typed(&row_str(r, "item_overrides_json")?, "CORRUPT_EXEMPTION_OVERRIDES")?;
    Ok(TaxExemptionCertDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        customer_id: row_opt_typed_id(r, "customer_id")?,
        company_id: row_opt_typed_id(r, "company_id")?,
        country_code: row_str(r, "country_code")?,
        state_code: row_opt_str(r, "state_code"),
        reason_code: row_str(r, "reason_code")?,
        certificate_number: row_str(r, "certificate_number")?,
        status,
        valid_from_ms: row_i64(r, "valid_from_ms")?,
        expires_at_ms: row_opt_i64(r, "expires_at_ms"),
        item_overrides: overrides,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_gst_invoice_row(r: &Map<String, Value>) -> Result<GstInvoiceDto, EngineError> {
    let document_kind = match row_str(r, "document_kind")?.as_str() {
        "TAX_INVOICE" => DocumentKind::TaxInvoice,
        "BILL_OF_SUPPLY" => DocumentKind::BillOfSupply,
        "INVOICE_CUM_BILL_OF_SUPPLY" => DocumentKind::InvoiceCumBillOfSupply,
        "SELF_INVOICE" => DocumentKind::SelfInvoice,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_DOCUMENT_KIND",
                message: format!("Unknown document_kind '{other}'"),
            });
        }
    };
    let supply_type = parse_supply_type(&row_str(r, "supply_type")?)?;
    let gstr_section = parse_gstr_section(&row_str(r, "gstr_section")?)?;
    let irn_status = match row_str(r, "irn_status")?.as_str() {
        "NOT_APPLICABLE" => IrnStatus::NotApplicable,
        "PENDING" => IrnStatus::Pending,
        "GENERATED" => IrnStatus::Generated,
        "CANCELLED" => IrnStatus::Cancelled,
        "FAILED" => IrnStatus::Failed,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_IRN_STATUS",
                message: format!("Unknown irn_status '{other}'"),
            });
        }
    };
    let seller_snapshot: PartyAddressSnapshot =
        decode_json_typed(&row_str(r, "seller_snapshot_json")?, "CORRUPT_SELLER_SNAPSHOT")?;
    let buyer_snapshot: PartyAddressSnapshot =
        decode_json_typed(&row_str(r, "buyer_snapshot_json")?, "CORRUPT_BUYER_SNAPSHOT")?;
    let dispatch_snapshot = row_opt_str(r, "dispatch_snapshot_json")
        .map(|s| decode_json_typed(&s, "CORRUPT_DISPATCH_SNAPSHOT"))
        .transpose()?;
    let ship_snapshot = row_opt_str(r, "ship_snapshot_json")
        .map(|s| decode_json_typed(&s, "CORRUPT_SHIP_SNAPSHOT"))
        .transpose()?;
    let export_snapshot = row_opt_str(r, "export_snapshot_json")
        .map(|s| decode_json_typed(&s, "CORRUPT_EXPORT_SNAPSHOT"))
        .transpose()?;
    let einvoice_payload = row_opt_str(r, "einvoice_payload_json")
        .map(|s| decode_json_typed(&s, "CORRUPT_EINVOICE_JSON"))
        .transpose()?;
    let hsn_summary: Vec<HsnSummaryEntry> =
        decode_json_typed(&row_str(r, "hsn_summary_json")?, "CORRUPT_HSN_SUMMARY")?;

    Ok(GstInvoiceDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        order_id: row_typed_id(r, "order_id")?,
        gstin_profile_id: row_typed_id(r, "gstin_profile_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        fiscal_year: row_str(r, "fiscal_year")?,
        invoice_number: row_str(r, "invoice_number")?,
        document_kind,
        supply_type,
        gst_mode: GstMode::parse(&row_str(r, "gst_mode")?)?,
        gstr_section,
        is_reverse_charge: row_bool(r, "is_reverse_charge")?,
        is_lut_wop: row_bool(r, "is_lut_wop")?,
        seller_gstin: row_opt_str(r, "seller_gstin"),
        seller_state_code: row_str(r, "seller_state_code")?,
        buyer_gstin: row_opt_str(r, "buyer_gstin"),
        buyer_pan_number_masked: row_opt_str(r, "buyer_pan_number_masked"),
        buyer_state_code: row_str(r, "buyer_state_code")?,
        buyer_gst_category: GstTreatment::parse(&row_str(r, "buyer_gst_category")?)?,
        seller_snapshot,
        buyer_snapshot,
        dispatch_snapshot,
        ship_snapshot,
        export_snapshot,
        taxable_minor: row_i64(r, "taxable_minor")?,
        cgst_minor: row_i64(r, "cgst_minor")?,
        sgst_minor: row_i64(r, "sgst_minor")?,
        igst_minor: row_i64(r, "igst_minor")?,
        cess_minor: row_i64(r, "cess_minor")?,
        tcs_minor: row_i64(r, "tcs_minor")?,
        tds_minor: row_i64(r, "tds_minor")?,
        round_off_minor: row_i64(r, "round_off_minor")?,
        total_minor: row_i64(r, "total_minor")?,
        requires_eway_bill: row_bool(r, "requires_eway_bill")?,
        requires_einvoice: row_bool(r, "requires_einvoice")?,
        irn_status,
        irn: row_opt_str(r, "irn"),
        ack_no: row_opt_str(r, "ack_no"),
        ack_dt: row_opt_str(r, "ack_dt"),
        signed_qr_code: row_opt_str(r, "signed_qr_code"),
        einvoice_payload,
        hsn_summary,
        upi_qr_payload: row_opt_str(r, "upi_qr_payload"),
        is_frozen: row_bool(r, "is_frozen")?,
        status: row_str(r, "status")?,
        issued_at_ms: row_i64(r, "issued_at_ms")?,
    })
}

pub fn decode_gst_invoice_line_row(r: &Map<String, Value>) -> Result<GstInvoiceLineDto, EngineError> {
    Ok(GstInvoiceLineDto {
        id: row_typed_id(r, "id")?,
        gst_invoice_id: row_typed_id(r, "gst_invoice_id")?,
        source_line_id: row_str(r, "source_line_id")?,
        sku: row_str(r, "sku")?,
        title: row_str(r, "title")?,
        hsn_code: row_str(r, "hsn_code")?,
        is_service: row_bool(r, "is_service")?,
        is_eco_9_5: row_bool(r, "is_eco_9_5")?,
        uqc: row_str(r, "uqc")?,
        qty: row_i64(r, "qty")?,
        unit_price_minor: row_i64(r, "unit_price_minor")?,
        discount_minor: row_i64(r, "discount_minor")?,
        spv_pretaxed_offset_minor: r.get("spv_pretaxed_offset_minor").and_then(|v| v.as_i64()).unwrap_or(0),
        taxable_minor: row_i64(r, "taxable_minor")?,
        gst_rate_ppm: row_i64(r, "gst_rate_ppm")?,
        cess_ppm: row_i64(r, "cess_ppm")?,
        cgst_minor: row_i64(r, "cgst_minor")?,
        sgst_minor: row_i64(r, "sgst_minor")?,
        igst_minor: row_i64(r, "igst_minor")?,
        cess_minor: row_i64(r, "cess_minor")?,
        line_total_minor: row_i64(r, "line_total_minor")?,
        gstr_section: parse_gstr_section(&row_str(r, "gstr_section")?)?,
    })
}

pub fn decode_credit_note_row(r: &Map<String, Value>) -> Result<GstCreditNoteDto, EngineError> {
    let note_kind = match row_str(r, "note_kind")?.as_str() {
        "CREDIT_NOTE" => NoteKind::CreditNote,
        "DEBIT_NOTE" => NoteKind::DebitNote,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_NOTE_KIND",
                message: format!("Unknown note_kind '{other}'"),
            });
        }
    };
    let adjustment_kind = match row_str(r, "adjustment_kind")?.as_str() {
        "STANDARD" => AdjustmentKind::Standard,
        "PRICE_ADJUSTMENT" => AdjustmentKind::PriceAdjustment,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_ADJ_KIND",
                message: format!("Unknown adjustment_kind '{other}'"),
            });
        }
    };
    let hsn_summary: Vec<HsnSummaryEntry> =
        decode_json_typed(&row_str(r, "hsn_summary_json")?, "CORRUPT_CN_HSN")?;
    let recorded_share_lines: Vec<RecordedShareCreditLine> =
        decode_json_typed(&row_str(r, "recorded_share_lines_json")?, "CORRUPT_CN_LINES")?;

    Ok(GstCreditNoteDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        refund_id: row_str(r, "refund_id")?,
        original_invoice_id: row_typed_id(r, "original_invoice_id")?,
        note_kind,
        adjustment_kind,
        note_number: row_str(r, "note_number")?,
        gstr_section: parse_gstr_section(&row_str(r, "gstr_section")?)?,
        reason: row_str(r, "reason")?,
        buyer_gstin: row_opt_str(r, "buyer_gstin"),
        buyer_state_code: row_str(r, "buyer_state_code")?,
        taxable_minor: row_i64(r, "taxable_minor")?,
        cgst_minor: row_i64(r, "cgst_minor")?,
        sgst_minor: row_i64(r, "sgst_minor")?,
        igst_minor: row_i64(r, "igst_minor")?,
        cess_minor: row_i64(r, "cess_minor")?,
        round_off_minor: row_i64(r, "round_off_minor")?,
        total_minor: row_i64(r, "total_minor")?,
        hsn_summary,
        recorded_share_lines,
        irn: row_opt_str(r, "irn"),
        issued_at_ms: row_i64(r, "issued_at_ms")?,
    })
}

pub fn parse_supply_type(raw: &str) -> Result<TaxSupplyType, EngineError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "ZERO_TAX" => Ok(TaxSupplyType::ZeroTax),
        "INTRASTATE_CGST_SGST" => Ok(TaxSupplyType::IntrastateCgstSgst),
        "INTERSTATE_IGST" => Ok(TaxSupplyType::InterstateIgst),
        "REVERSE_CHARGE_CGST_SGST" => Ok(TaxSupplyType::ReverseChargeCgstSgst),
        "REVERSE_CHARGE_IGST" => Ok(TaxSupplyType::ReverseChargeIgst),
        "EXPORT_WP" => Ok(TaxSupplyType::ExportWp),
        "EXPORT_WOP_LUT" => Ok(TaxSupplyType::ExportWopLut),
        "SEZ_WP" => Ok(TaxSupplyType::SezWp),
        "SEZ_WOP_LUT" => Ok(TaxSupplyType::SezWopLut),
        "COMPOSITION_ZERO_TAX" => Ok(TaxSupplyType::CompositionZeroTax),
        other => Err(EngineError::Validation {
            code: "CORRUPT_SUPPLY_TYPE",
            message: format!("Unknown supply_type '{other}'"),
        }),
    }
}

pub fn parse_gstr_section(raw: &str) -> Result<GstrSection, EngineError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "B2B" => Ok(GstrSection::B2b),
        "B2CL" => Ok(GstrSection::B2cl),
        "B2CS" => Ok(GstrSection::B2cs),
        "EXPWP" => Ok(GstrSection::Expwp),
        "EXPWOP" => Ok(GstrSection::Expwop),
        "SEZWP" => Ok(GstrSection::Sezwp),
        "SEZWOP" => Ok(GstrSection::Sezwop),
        "CDNR" => Ok(GstrSection::Cdnr),
        "CDNUR" => Ok(GstrSection::Cdnur),
        "ECO_9_5" => Ok(GstrSection::Eco95),
        "NIL_EXEMPT_NONGST" => Ok(GstrSection::NilExemptNongst),
        other => Err(EngineError::Validation {
            code: "CORRUPT_GSTR_SECTION",
            message: format!("Unknown gstr_section '{other}'"),
        }),
    }
}
