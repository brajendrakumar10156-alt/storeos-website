//! Pure India GST Engine: 4 GST modes, 8 buyer treatments, `96` Overseas + `97` Other Territory PoS,
//! odd-paisa `CGST == SGST` split, Export/SEZ LUT WOP & RCM Self-Invoice (`storeos-tax`).

use crate::engine_calc::add_i64;
use crate::engine_gst_shipping::{
    aggregate_hsn_summary, classify_gstr_section, compute_shipping_lines, compute_single_gst_line,
    determine_document_kind,
};
use crate::models_gst::{
    DocumentKind, GstMode, GstTreatment, GstrSection, HsnSummaryEntry, TaxConfigDto,
    TaxGstinProfileDto, TaxSupplyType,
};
use crate::models_gst_inputs::GenerateGstInvoiceInput;
use crate::validators::{mask_tax_identifier, normalize_opt_province};
use storeos_kernel::types::{EngineError, Paise};
use storeos_region::validate_gstin_15_mod36;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputedGstLine {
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
    pub spv_pretaxed_offset_minor: i64,
    pub taxable_minor: i64,
    pub gst_rate_ppm: i64,
    pub cess_ppm: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
    pub line_total_minor: i64,
    pub round_off_minor: i64,
    pub gstr_section: GstrSection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputedGstDocument {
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
    pub lines: Vec<ComputedGstLine>,
    pub hsn_summary: Vec<HsnSummaryEntry>,
    pub taxable_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub cess_minor: i64,
    pub round_off_minor: i64,
    pub total_minor: i64,
    pub requires_eway_bill: bool,
    pub requires_einvoice: bool,
    pub upi_qr_payload: Option<String>,
}

pub fn calculate_indian_gst_document(
    config: &TaxConfigDto,
    profile: &TaxGstinProfileDto,
    req: &GenerateGstInvoiceInput,
    now_ms: i64,
) -> Result<ComputedGstDocument, EngineError> {
    if req.lines.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_GST_INVOICE_LINES",
            message: "GST invoice requires at least one line item".to_string(),
        });
    }

    let is_overseas = req.buyer_gst_category == GstTreatment::Overseas;
    let pos_state = normalize_opt_province("IN", Some(&req.place_of_supply_state_code), is_overseas)?
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_POS_STATE",
            message: "Place of supply state code is required".to_string(),
        })?;
    if !is_overseas && pos_state == "96" {
        return Err(EngineError::Validation {
            code: "INVALID_POS_STATE",
            message: "State code '96' (Overseas) is valid only for Overseas treatment".to_string(),
        });
    }

    let buyer_gstin = validate_buyer_gstin(
        config.gst_mode,
        req.buyer_gst_category,
        req.buyer_gstin.as_deref(),
        req.is_reverse_charge && req.is_self_invoice,
    )?;
    let buyer_pan_number_masked = buyer_gstin
        .as_deref()
        .and_then(|g| g.get(2..12))
        .map(mask_tax_identifier);

    let seller_state = profile.state_code.clone();
    let has_active_lut = profile.lut_number.is_some()
        && profile.lut_valid_from_ms.is_none_or(|f| now_ms >= f)
        && profile.lut_valid_to_ms.is_none_or(|t| now_ms <= t);

    let is_export = req.buyer_gst_category == GstTreatment::Overseas;
    let is_sez = req.buyer_gst_category == GstTreatment::Sez;
    let is_interstate = (seller_state != pos_state) || is_export || is_sez;

    let (supply_type, is_lut_wop, force_zero_tax) = classify_supply(
        config.gst_mode,
        is_export,
        is_sez,
        is_interstate,
        req.is_reverse_charge,
        req.prefer_lut_wop,
        has_active_lut,
    );

    let mut lines = Vec::with_capacity(req.lines.len() + 2);
    for inp in &req.lines {
        lines.push(compute_single_gst_line(
            inp,
            config.gst_mode,
            is_interstate,
            force_zero_tax,
            GstrSection::B2cs,
        )?);
    }

    let item_count = lines.len();
    if req.shipping_charge_minor < 0 {
        return Err(EngineError::Validation {
            code: "NEGATIVE_SHIPPING_CHARGE",
            message: "Shipping charge cannot be negative".to_string(),
        });
    }
    if req.shipping_charge_minor > 0 {
        lines.extend(compute_shipping_lines(
            config,
            req.shipping_charge_minor,
            &lines,
            is_interstate,
            force_zero_tax,
        )?);
    }

    let (mut taxable_minor, mut cgst_minor, mut sgst_minor, mut igst_minor, mut cess_minor, mut round_off_minor) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64);
    for l in &lines {
        taxable_minor = add_i64(taxable_minor, l.taxable_minor)?;
        cgst_minor = add_i64(cgst_minor, l.cgst_minor)?;
        sgst_minor = add_i64(sgst_minor, l.sgst_minor)?;
        igst_minor = add_i64(igst_minor, l.igst_minor)?;
        cess_minor = add_i64(cess_minor, l.cess_minor)?;
        round_off_minor = add_i64(round_off_minor, l.round_off_minor)?;
    }
    let tax_sum = add_i64(add_i64(cgst_minor, sgst_minor)?, add_i64(igst_minor, cess_minor)?)?;
    let total_minor = add_i64(add_i64(taxable_minor, tax_sum)?, round_off_minor)?;
    let _ = Paise(total_minor).validate_d1_safe()?;

    let item_slice = lines.get(..item_count).unwrap_or(&[]);
    let document_kind = determine_document_kind(config.gst_mode, req.is_reverse_charge, req.is_self_invoice, item_slice);
    let gstr_section = classify_gstr_section(
        config, supply_type, buyer_gstin.is_some(), req.buyer_gst_category, is_interstate, total_minor, item_slice,
    );

    for l in &mut lines {
        l.gstr_section = if l.is_eco_9_5 { GstrSection::Eco95 } else { gstr_section };
    }

    let hsn_summary = aggregate_hsn_summary(&lines)?;
    let all_services = lines.iter().all(|l| l.is_service);
    let requires_eway_bill = !all_services
        && !matches!(config.gst_mode, GstMode::ZeroGst)
        && total_minor >= config.eway_threshold_minor;
    let requires_einvoice = config.annual_turnover_minor >= config.einvoice_turnover_threshold_minor
        && matches!(
            gstr_section,
            GstrSection::B2b | GstrSection::Expwp | GstrSection::Expwop | GstrSection::Sezwp | GstrSection::Sezwop
        );

    let upi_qr_payload = (!req.is_paid).then(|| {
        config.seller_upi_vpa.as_deref().map(|vpa| {
            let rupees = total_minor / 100;
            let rem_paise = (total_minor % 100).abs();
            format!(
                "upi://pay?pa={}&pn={}&am={rupees}.{rem_paise:02}&cu=INR",
                vpa.trim(),
                profile.legal_name.trim().replace(' ', "%20")
            )
        })
    }).flatten();

    Ok(ComputedGstDocument {
        document_kind, supply_type, gst_mode: config.gst_mode, gstr_section,
        is_reverse_charge: req.is_reverse_charge, is_lut_wop,
        seller_gstin: Some(profile.gstin.clone()), seller_state_code: seller_state,
        buyer_gstin, buyer_pan_number_masked, buyer_state_code: pos_state,
        buyer_gst_category: req.buyer_gst_category, lines, hsn_summary, taxable_minor,
        cgst_minor, sgst_minor, igst_minor, cess_minor, round_off_minor, total_minor,
        requires_eway_bill, requires_einvoice, upi_qr_payload,
    })
}

fn validate_buyer_gstin(
    mode: GstMode,
    treatment: GstTreatment,
    raw: Option<&str>,
    is_rcm_self_invoice: bool,
) -> Result<Option<String>, EngineError> {
    let clean_opt = raw.map(str::trim).filter(|s| !s.is_empty());
    if matches!(mode, GstMode::ZeroGst | GstMode::Composition)
        && (treatment.requires_gstin() || clean_opt.is_some())
    {
        return Err(EngineError::Validation {
            code: "B2B_FORBIDDEN_IN_MODE",
            message: format!("GST mode '{}' prohibits B2B GSTIN invoicing", mode.as_str()),
        });
    }
    if treatment == GstTreatment::UinHolders {
        let uin = clean_opt.ok_or_else(|| EngineError::Validation {
            code: "BUYER_UIN_REQUIRED",
            message: "UIN holder treatment requires a 15-character UIN".to_string(),
        })?;
        let up = uin.to_ascii_uppercase();
        if up.len() != 15 || !up.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(EngineError::Validation {
                code: "INVALID_UIN",
                message: "UIN must be exactly 15 uppercase alphanumeric characters".to_string(),
            });
        }
        return Ok(Some(up));
    }
    if treatment.requires_gstin() && clean_opt.is_none() {
        return Err(EngineError::Validation {
            code: "BUYER_GSTIN_REQUIRED",
            message: format!("GST treatment '{}' requires a buyer GSTIN", treatment.as_str()),
        });
    }
    let validated = clean_opt.map(validate_gstin_15_mod36).transpose()?;
    if mode == GstMode::ExclusiveB2B
        && !is_rcm_self_invoice
        && treatment == GstTreatment::Unregistered
        && validated.is_none()
    {
        return Err(EngineError::Validation {
            code: "B2B_REQUIRES_BUYER_GSTIN",
            message: "Exclusive B2B mode requires a valid Mod-36 buyer GSTIN".to_string(),
        });
    }
    Ok(validated)
}

fn classify_supply(
    mode: GstMode, is_export: bool, is_sez: bool, is_interstate: bool,
    is_rcm: bool, prefer_lut: bool, has_active_lut: bool,
) -> (TaxSupplyType, bool, bool) {
    match mode {
        GstMode::ZeroGst => (TaxSupplyType::ZeroTax, false, true),
        GstMode::Composition => (TaxSupplyType::CompositionZeroTax, false, true),
        GstMode::MrpInclusive | GstMode::ExclusiveB2B => {
            if is_export {
                if prefer_lut && has_active_lut { (TaxSupplyType::ExportWopLut, true, true) } else { (TaxSupplyType::ExportWp, false, false) }
            } else if is_sez {
                if prefer_lut && has_active_lut { (TaxSupplyType::SezWopLut, true, true) } else { (TaxSupplyType::SezWp, false, false) }
            } else if is_rcm {
                let st = if is_interstate { TaxSupplyType::ReverseChargeIgst } else { TaxSupplyType::ReverseChargeCgstSgst };
                (st, false, false)
            } else {
                let st = if is_interstate { TaxSupplyType::InterstateIgst } else { TaxSupplyType::IntrastateCgstSgst };
                (st, false, false)
            }
        }
    }
}
