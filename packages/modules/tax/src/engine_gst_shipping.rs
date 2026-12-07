//! Shipping SAC slab computation, document-kind determination & GSTR-1 bucket classification (`storeos-tax`).

use crate::engine_calc::{add_i64, extract_net_from_inclusive, largest_remainder_split, mul_ppm_half_up};
use crate::engine_gst::ComputedGstLine;
use crate::models::ShippingTaxStrategy;
use crate::models_gst::{
    DocumentKind, GstMode, GstTreatment, GstrSection, HsnSummaryEntry, TaxConfigDto,
    TaxSupplyType,
};
use crate::models_gst_inputs::GstInvoiceLineInput;
use crate::validators::{validate_gst_hsn_sac, validate_rate_ppm, validate_uqc};
use std::collections::BTreeMap;
use storeos_kernel::types::{EngineError, Paise};
use storeos_mod_common::require_non_empty;

pub(crate) fn compute_single_gst_line(
    inp: &GstInvoiceLineInput,
    mode: GstMode,
    is_interstate: bool,
    force_zero_tax: bool,
    section: GstrSection,
) -> Result<ComputedGstLine, EngineError> {
    if inp.qty <= 0 || inp.unit_price_minor < 0 || inp.discount_minor < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_GST_LINE_AMOUNTS",
            message: format!("Line '{}' qty/price/discount invalid", inp.source_line_id),
        });
    }
    let source_line_id = require_non_empty(&inp.source_line_id, "INVALID_LINE_ID", "source_line_id", 128)?;
    let sku = require_non_empty(&inp.sku, "INVALID_SKU", "sku", 64)?;
    let title = require_non_empty(&inp.title, "INVALID_TITLE", "title", 200)?;
    let hsn = validate_gst_hsn_sac(&inp.hsn_code)?;
    let uqc = validate_uqc(&inp.uqc)?;
    validate_rate_ppm(inp.gst_rate_ppm)?;
    validate_rate_ppm(inp.cess_ppm)?;

    let line_gross = inp
        .unit_price_minor
        .checked_mul(inp.qty)
        .ok_or(EngineError::MathOverflow)?
        .checked_sub(inp.discount_minor)
        .ok_or(EngineError::MathOverflow)?;
    if line_gross < 0 {
        return Err(EngineError::Validation {
            code: "DISCOUNT_EXCEEDS_LINE",
            message: format!("Discount exceeds gross amount on line '{source_line_id}'"),
        });
    }
    if inp.spv_pretaxed_offset_minor < 0 {
        return Err(EngineError::Validation {
            code: "NEGATIVE_SPV_OFFSET",
            message: format!("SPV pre-taxed offset cannot be negative on line '{source_line_id}'"),
        });
    }

    let (eff_gst, eff_cess) = if force_zero_tax || inp.is_exempt_or_nil {
        (0, 0)
    } else {
        (inp.gst_rate_ppm, inp.cess_ppm)
    };

    let (taxable_minor, gst_total, cess_minor) =
        if mode == GstMode::MrpInclusive || (eff_gst == 0 && eff_cess == 0) {
            let net_gross = line_gross
                .checked_sub(inp.spv_pretaxed_offset_minor)
                .ok_or(EngineError::MathOverflow)?;
            if net_gross < 0 {
                return Err(EngineError::Validation {
                    code: "SPV_OFFSET_EXCEEDS_LINE",
                    message: format!("SPV pre-taxed offset exceeds gross amount on line '{source_line_id}'"),
                });
            }
            if mode == GstMode::MrpInclusive {
                let combined = add_i64(eff_gst, eff_cess)?;
                let net = extract_net_from_inclusive(net_gross, combined)?;
                let total_tax = net_gross - net;
                if eff_cess == 0 {
                    (net, total_tax, 0)
                } else {
                    let cess = mul_ppm_half_up(net, eff_cess)?;
                    (net, total_tax.saturating_sub(cess), cess)
                }
            } else {
                (net_gross, 0, 0)
            }
        } else {
            let base_gst = mul_ppm_half_up(line_gross, eff_gst)?;
            let base_cess = mul_ppm_half_up(line_gross, eff_cess)?;
            let line_inclusive = add_i64(line_gross, add_i64(base_gst, base_cess)?)?;
            if inp.spv_pretaxed_offset_minor > line_inclusive {
                return Err(EngineError::Validation {
                    code: "SPV_OFFSET_EXCEEDS_LINE",
                    message: format!("SPV pre-taxed offset exceeds gross amount on line '{source_line_id}'"),
                });
            }
            if inp.spv_pretaxed_offset_minor == 0 {
                (line_gross, base_gst, base_cess)
            } else if inp.spv_pretaxed_offset_minor == line_inclusive {
                (0, 0, 0)
            } else {
                let combined = add_i64(eff_gst, eff_cess)?;
                let spv_net = extract_net_from_inclusive(inp.spv_pretaxed_offset_minor, combined)?;
                let rem_taxable = line_gross.saturating_sub(spv_net);
                let gst = mul_ppm_half_up(rem_taxable, eff_gst)?;
                let cess = mul_ppm_half_up(rem_taxable, eff_cess)?;
                (rem_taxable, gst, cess)
            }
        };

    let (cgst_minor, sgst_minor, igst_minor, round_off_minor) = if is_interstate {
        (0, 0, gst_total, 0)
    } else {
        let (c, s, r) = Paise::split_equal_cgst_sgst(Paise(gst_total))?;
        (c.0, s.0, 0, r.0)
    };

    let taxes = add_i64(add_i64(cgst_minor, sgst_minor)?, add_i64(igst_minor, cess_minor)?)?;
    let line_total_minor = add_i64(add_i64(taxable_minor, taxes)?, round_off_minor)?;

    Ok(ComputedGstLine {
        source_line_id,
        sku,
        title,
        hsn_code: hsn.code,
        is_service: hsn.is_service,
        is_eco_9_5: inp.is_eco_9_5,
        uqc,
        qty: inp.qty,
        unit_price_minor: inp.unit_price_minor,
        discount_minor: inp.discount_minor,
        spv_pretaxed_offset_minor: inp.spv_pretaxed_offset_minor,
        taxable_minor,
        gst_rate_ppm: eff_gst,
        cess_ppm: eff_cess,
        cgst_minor,
        sgst_minor,
        igst_minor,
        cess_minor,
        line_total_minor,
        round_off_minor,
        gstr_section: section,
    })
}

pub(crate) fn compute_shipping_lines(
    config: &TaxConfigDto,
    shipping_minor: i64,
    item_lines: &[ComputedGstLine],
    is_interstate: bool,
    force_zero_tax: bool,
) -> Result<Vec<ComputedGstLine>, EngineError> {
    let sac = validate_gst_hsn_sac(&config.shipping_sac_code)?;
    if !sac.is_service {
        return Err(EngineError::Validation {
            code: "INVALID_SHIPPING_SAC",
            message: "shipping_sac_code must be a 99* SAC service code".to_string(),
        });
    }
    if force_zero_tax {
        return Ok(vec![compute_single_gst_line(
            &shipping_input_line("SHIP_0", &sac.code, shipping_minor, 0, 0),
            config.gst_mode,
            is_interstate,
            true,
            GstrSection::B2cs,
        )?]);
    }

    match config.shipping_tax_strategy {
        ShippingTaxStrategy::FixedRateBps => {
            let ppm = config.fixed_shipping_tax_bps.checked_mul(100).ok_or(EngineError::MathOverflow)?;
            Ok(vec![compute_single_gst_line(
                &shipping_input_line("SHIP_FIXED", &sac.code, shipping_minor, ppm, 0),
                config.gst_mode, is_interstate, false, GstrSection::B2cs,
            )?])
        }
        ShippingTaxStrategy::HighestItemRate => {
            let (max_gst, max_cess) = item_lines.iter().map(|l| (l.gst_rate_ppm, l.cess_ppm)).max().unwrap_or((0, 0));
            Ok(vec![compute_single_gst_line(
                &shipping_input_line("SHIP_HIGHEST", &sac.code, shipping_minor, max_gst, max_cess),
                config.gst_mode, is_interstate, false, GstrSection::B2cs,
            )?])
        }
        ShippingTaxStrategy::WeightedBlended => {
            let use_taxable = item_lines.iter().any(|l| l.taxable_minor > 0);
            let total_weight: i128 = item_lines
                .iter()
                .map(|l| i128::from(shipping_line_weight(l, use_taxable)))
                .sum();
            let blended_ppm = if total_weight > 0 {
                let weighted: i128 = item_lines
                    .iter()
                    .map(|l| {
                        i128::from(shipping_line_weight(l, use_taxable))
                            * i128::from(l.gst_rate_ppm)
                    })
                    .sum();
                i64::try_from(weighted / total_weight).map_err(|_| EngineError::MathOverflow)?
            } else {
                0
            };
            Ok(vec![compute_single_gst_line(
                &shipping_input_line("SHIP_BLENDED", &sac.code, shipping_minor, blended_ppm, 0),
                config.gst_mode, is_interstate, false, GstrSection::B2cs,
            )?])
        }
        ShippingTaxStrategy::ProportionalSplit => {
            let use_taxable = item_lines.iter().any(|l| l.taxable_minor > 0);
            let mut by_slab: BTreeMap<(i64, i64), i64> = BTreeMap::new();
            for l in item_lines {
                let w = shipping_line_weight(l, use_taxable);
                let slot = by_slab.entry((l.gst_rate_ppm, l.cess_ppm)).or_insert(0);
                *slot = add_i64(*slot, w)?;
            }
            if by_slab.is_empty() {
                return Ok(Vec::new());
            }
            let slabs: Vec<(i64, i64)> = by_slab.keys().copied().collect();
            let weights: Vec<i64> = by_slab.values().copied().collect();
            let splits = largest_remainder_split(shipping_minor, &weights)?;
            let mut out = Vec::new();
            for ((gst_ppm, cess_ppm), amt) in slabs.into_iter().zip(splits) {
                if amt <= 0 { continue; }
                let sid = format!("SHIP_{gst_ppm}");
                out.push(compute_single_gst_line(
                    &shipping_input_line(&sid, &sac.code, amt, gst_ppm, cess_ppm),
                    config.gst_mode, is_interstate, false, GstrSection::B2cs,
                )?);
            }
            Ok(out)
        }
    }
}

fn shipping_line_weight(l: &ComputedGstLine, use_taxable: bool) -> i64 {
    if use_taxable {
        l.taxable_minor.max(0)
    } else {
        l.unit_price_minor
            .saturating_mul(l.qty)
            .saturating_sub(l.discount_minor)
            .max(1)
    }
}

fn shipping_input_line(id: &str, sac: &str, minor: i64, gst_ppm: i64, cess_ppm: i64) -> GstInvoiceLineInput {
    GstInvoiceLineInput {
        source_line_id: id.to_string(), sku: "SHIPPING".to_string(),
        title: "Shipping & Handling".to_string(), hsn_code: sac.to_string(),
        uqc: "OTH".to_string(), qty: 1, unit_price_minor: minor, discount_minor: 0,
        gst_rate_ppm: gst_ppm, cess_ppm, is_eco_9_5: false,
        is_exempt_or_nil: gst_ppm == 0 && cess_ppm == 0,
        spv_pretaxed_offset_minor: 0,
    }
}

pub(crate) fn determine_document_kind(
    mode: GstMode, is_rcm: bool, is_self_invoice: bool, items: &[ComputedGstLine],
) -> DocumentKind {
    if matches!(mode, GstMode::ZeroGst | GstMode::Composition) {
        return DocumentKind::BillOfSupply;
    }
    if is_rcm && is_self_invoice {
        return DocumentKind::SelfInvoice;
    }
    let has_taxed = items.iter().any(|l| l.gst_rate_ppm > 0 || l.cess_ppm > 0);
    let has_zero = items.iter().any(|l| l.gst_rate_ppm == 0 && l.cess_ppm == 0);
    match (has_taxed, has_zero) {
        (false, _) => DocumentKind::BillOfSupply,
        (true, true) => DocumentKind::InvoiceCumBillOfSupply,
        (true, false) => DocumentKind::TaxInvoice,
    }
}

pub(crate) fn classify_gstr_section(
    config: &TaxConfigDto, supply: TaxSupplyType, has_buyer_gstin: bool,
    treatment: GstTreatment, is_interstate: bool, total_minor: i64, items: &[ComputedGstLine],
) -> GstrSection {
    match supply {
        TaxSupplyType::ExportWp => return GstrSection::Expwp,
        TaxSupplyType::ExportWopLut => return GstrSection::Expwop,
        TaxSupplyType::SezWp => return GstrSection::Sezwp,
        TaxSupplyType::SezWopLut => return GstrSection::Sezwop,
        TaxSupplyType::ZeroTax | TaxSupplyType::CompositionZeroTax => return GstrSection::NilExemptNongst,
        _ => {}
    }
    if !items.is_empty() && items.iter().all(|l| l.is_eco_9_5) {
        return GstrSection::Eco95;
    }
    if items.iter().all(|l| l.gst_rate_ppm == 0 && l.cess_ppm == 0) {
        return GstrSection::NilExemptNongst;
    }
    if has_buyer_gstin && matches!(treatment, GstTreatment::RegisteredRegular | GstTreatment::Composition | GstTreatment::DeemedExport | GstTreatment::UinHolders) {
        GstrSection::B2b
    } else if is_interstate && total_minor > config.b2cl_threshold_minor {
        GstrSection::B2cl
    } else {
        GstrSection::B2cs
    }
}

pub(crate) fn aggregate_hsn_summary(lines: &[ComputedGstLine]) -> Result<Vec<HsnSummaryEntry>, EngineError> {
    let mut map: BTreeMap<(String, bool, i64), HsnSummaryEntry> = BTreeMap::new();
    for l in lines {
        let e = map.entry((l.hsn_code.clone(), l.is_service, l.gst_rate_ppm)).or_insert_with(|| HsnSummaryEntry {
            hsn_code: l.hsn_code.clone(), is_service: l.is_service, gst_rate_ppm: l.gst_rate_ppm,
            total_qty: 0, taxable_minor: 0, cgst_minor: 0, sgst_minor: 0, igst_minor: 0, cess_minor: 0,
        });
        e.total_qty = add_i64(e.total_qty, l.qty)?;
        e.taxable_minor = add_i64(e.taxable_minor, l.taxable_minor)?;
        e.cgst_minor = add_i64(e.cgst_minor, l.cgst_minor)?;
        e.sgst_minor = add_i64(e.sgst_minor, l.sgst_minor)?;
        e.igst_minor = add_i64(e.igst_minor, l.igst_minor)?;
        e.cess_minor = add_i64(e.cess_minor, l.cess_minor)?;
    }
    Ok(map.into_values().collect())
}
