//! Pure-decimal India GST (`998314`), Rule 46(b) sequential doc formatting,
//! LUT export zero-rating, FX-to-INR GSTR-1 equivalence & IRP credit note netting.

use crate::models::PlatformGstTreatment;
use crate::models_ops::PlatformInvoiceLineSnapshot;
use crate::validators::validate_gst_rate_bps;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};
use storeos_tax::engine_calc::{extract_net_from_inclusive, mul_ppm_half_up};
use storeos_tax::validators::{validate_doc_number_rule46b, validate_gst_hsn_sac};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputedPlatformBill {
    pub doc_kind: String,
    pub supply_type: String,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub round_off_minor: i64,
    pub total_minor: Paise,
    pub inr_equiv_total_paise: Paise,
    pub fx_rate_bps: u32,
    pub lines: Vec<PlatformInvoiceLineSnapshot>,
}

/// Formats and strictly validates Rule 46(b) GST invoice/credit-note numbering (`<= 16` chars).
pub fn format_platform_doc_number(
    prefix: &str,
    fy_label: &str,
    seq: i64,
) -> Result<String, EngineError> {
    if seq < 1 {
        return Err(EngineError::Validation {
            code: "INVALID_DOC_SEQUENCE",
            message: "Document sequence must be >= 1".to_string(),
        });
    }
    let clean_prefix = prefix.trim().to_ascii_uppercase();
    let norm_prefix = if clean_prefix.is_empty() {
        "BIL".to_string()
    } else {
        clean_prefix
    };
    let doc_number = format!("{norm_prefix}/{fy_label}/{seq:04}");
    validate_doc_number_rule46b(&doc_number)?;
    Ok(doc_number)
}

/// Converts a foreign-currency minor amount into INR paise using `usd_inr_effective_rate_bps` (e.g. `8500` = ₹85.00).
pub fn convert_minor_to_inr_paise(
    currency_code: CurrencyCode,
    amount_minor: Paise,
    usd_inr_effective_rate_bps: u32,
) -> Result<(u32, Paise), EngineError> {
    if amount_minor.0 < 0 {
        return Err(EngineError::Validation {
            code: "NEGATIVE_AMOUNT",
            message: "Invoice amount cannot be negative".to_string(),
        });
    }
    if currency_code == CurrencyCode::INR {
        return Ok((100, amount_minor));
    }
    if usd_inr_effective_rate_bps == 0 {
        return Err(EngineError::Validation {
            code: "INVALID_FX_RATE",
            message: "USD/INR effective rate bps must be > 0 for non-INR invoicing".to_string(),
        });
    }
    let scaled = Decimal::from(amount_minor.0)
        .checked_mul(Decimal::from(usd_inr_effective_rate_bps))
        .ok_or(EngineError::MathOverflow)?
        .checked_div(Decimal::from(100_i64))
        .ok_or(EngineError::MathOverflow)?
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let paise = scaled.to_i64().ok_or(EngineError::MathOverflow)?;
    Ok((usd_inr_effective_rate_bps, Paise(paise)))
}

#[allow(clippy::too_many_arguments)]
pub fn compute_gst_invoice_bill(
    currency_code: CurrencyCode,
    title: &str,
    sac_code: &str,
    amount_minor: Paise,
    gst_rate_bps: u32,
    tax_inclusive: bool,
    gst_treatment: PlatformGstTreatment,
    seller_state_code: &str,
    buyer_country_code: &str,
    buyer_state_code: &str,
    active_lut: Option<(&str, i64, i64)>,
    usd_inr_effective_rate_bps: u32,
    issued_at_ms: i64,
) -> Result<ComputedPlatformBill, EngineError> {
    if amount_minor.0 < 0 {
        return Err(EngineError::Validation {
            code: "NEGATIVE_BILL_AMOUNT",
            message: "Bill amount_minor cannot be negative".to_string(),
        });
    }
    let clean_sac = validate_gst_hsn_sac(sac_code)?;
    validate_gst_rate_bps(gst_rate_bps)?;

    let (eff_gst_rate_bps, supply_type) = match gst_treatment {
        PlatformGstTreatment::SezWop | PlatformGstTreatment::OverseasExport => {
            let valid_lut = active_lut.is_some_and(|(num, from_ms, until_ms)| {
                !num.trim().is_empty() && issued_at_ms >= from_ms && issued_at_ms <= until_ms
            });
            if !valid_lut {
                return Err(EngineError::Validation {
                    code: "MISSING_OR_EXPIRED_LUT",
                    message: "Active GST LUT is required for SEZ_WOP / OVERSEAS_EXPORT zero-rating".to_string(),
                });
            }
            let st = if gst_treatment == PlatformGstTreatment::SezWop {
                "SEZ_WOP"
            } else {
                "EXPORT_WOP"
            };
            (0_u32, st.to_string())
        }
        PlatformGstTreatment::SezWp => (gst_rate_bps, "INTER_STATE".to_string()),
        PlatformGstTreatment::Regular
        | PlatformGstTreatment::Composition
        | PlatformGstTreatment::Unregistered => {
            let is_intra = buyer_country_code.trim().eq_ignore_ascii_case("IN")
                && seller_state_code.trim().eq_ignore_ascii_case(buyer_state_code.trim());
            let st = if is_intra { "INTRA_STATE" } else { "INTER_STATE" };
            (gst_rate_bps, st.to_string())
        }
    };

    let rate_ppm = i64::from(eff_gst_rate_bps)
        .checked_mul(100)
        .ok_or(EngineError::MathOverflow)?;
    let (taxable_minor, total_tax_minor) = if eff_gst_rate_bps == 0 || amount_minor == Paise::ZERO {
        (amount_minor, Paise::ZERO)
    } else if tax_inclusive {
        let net = extract_net_from_inclusive(amount_minor.0, rate_ppm)?;
        let tax = amount_minor.0.checked_sub(net).ok_or(EngineError::MathOverflow)?;
        (Paise(net), Paise(tax))
    } else {
        let tax = mul_ppm_half_up(amount_minor.0, rate_ppm)?;
        (amount_minor, Paise(tax))
    };

    let (cgst_minor, sgst_minor, igst_minor, round_off_minor) = if supply_type == "INTRA_STATE" {
        let (cgst, sgst, ro) = Paise::split_equal_cgst_sgst(total_tax_minor)?;
        (cgst, sgst, Paise::ZERO, ro.0)
    } else {
        (Paise::ZERO, Paise::ZERO, total_tax_minor, 0)
    };

    let total_minor = Paise(
        taxable_minor
            .0
            .checked_add(cgst_minor.0)
            .and_then(|v| v.checked_add(sgst_minor.0))
            .and_then(|v| v.checked_add(igst_minor.0))
            .and_then(|v| v.checked_add(round_off_minor))
            .ok_or(EngineError::MathOverflow)?,
    );

    let (fx_rate_bps, inr_equiv_total_paise) =
        convert_minor_to_inr_paise(currency_code, total_minor, usd_inr_effective_rate_bps)?;
    let doc_kind = if total_minor == Paise::ZERO {
        "BILL_OF_SUPPLY".to_string()
    } else {
        "TAX_INVOICE".to_string()
    };

    let line = PlatformInvoiceLineSnapshot {
        line_no: 1,
        description: title.trim().to_string(),
        sac_code: clean_sac.code,
        qty: 1,
        unit_minor: taxable_minor.0,
        discount_minor: 0,
        taxable_minor: taxable_minor.0,
        gst_rate_bps: eff_gst_rate_bps,
        cgst_minor: cgst_minor.0,
        sgst_minor: sgst_minor.0,
        igst_minor: igst_minor.0,
        line_total_minor: total_minor.0,
    };

    Ok(ComputedPlatformBill {
        doc_kind,
        supply_type,
        taxable_minor,
        cgst_minor,
        sgst_minor,
        igst_minor,
        round_off_minor,
        total_minor,
        inr_equiv_total_paise,
        fx_rate_bps,
        lines: vec![line],
    })
}

/// Groups invoice/credit-note lines by `(sac_code, gst_rate_bps)` so negative adjustment lines
/// become non-negative IRP `Discount` values instead of negative NIC line items.
pub fn net_credit_note_lines_irp(
    lines: &[PlatformInvoiceLineSnapshot],
) -> Result<Vec<PlatformInvoiceLineSnapshot>, EngineError> {
    if lines.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_INVOICE_LINES",
            message: "At least one invoice line is required for IRP netting".to_string(),
        });
    }
    let mut grouped: BTreeMap<(String, u32), PlatformInvoiceLineSnapshot> = BTreeMap::new();
    for line in lines {
        let key = (line.sac_code.trim().to_string(), line.gst_rate_bps);
        if let Some(acc) = grouped.get_mut(&key) {
            if line.taxable_minor < 0 {
                let abs_neg = line.taxable_minor.checked_abs().ok_or(EngineError::MathOverflow)?;
                acc.discount_minor = acc
                    .discount_minor
                    .checked_add(abs_neg)
                    .and_then(|v| v.checked_add(line.discount_minor))
                    .ok_or(EngineError::MathOverflow)?;
            } else {
                acc.unit_minor = acc
                    .unit_minor
                    .checked_add(line.unit_minor)
                    .ok_or(EngineError::MathOverflow)?;
                acc.discount_minor = acc
                    .discount_minor
                    .checked_add(line.discount_minor)
                    .ok_or(EngineError::MathOverflow)?;
            }
            acc.taxable_minor = acc
                .taxable_minor
                .checked_add(line.taxable_minor)
                .ok_or(EngineError::MathOverflow)?;
            acc.cgst_minor = acc
                .cgst_minor
                .checked_add(line.cgst_minor)
                .ok_or(EngineError::MathOverflow)?;
            acc.sgst_minor = acc
                .sgst_minor
                .checked_add(line.sgst_minor)
                .ok_or(EngineError::MathOverflow)?;
            acc.igst_minor = acc
                .igst_minor
                .checked_add(line.igst_minor)
                .ok_or(EngineError::MathOverflow)?;
            acc.line_total_minor = acc
                .line_total_minor
                .checked_add(line.line_total_minor)
                .ok_or(EngineError::MathOverflow)?;
        } else {
            let mut init = line.clone();
            if init.taxable_minor < 0 {
                let abs_neg = init.taxable_minor.checked_abs().ok_or(EngineError::MathOverflow)?;
                init.discount_minor = init
                    .discount_minor
                    .checked_add(abs_neg)
                    .ok_or(EngineError::MathOverflow)?;
                init.unit_minor = 0;
            }
            grouped.insert(key, init);
        }
    }

    let mut out = Vec::with_capacity(grouped.len());
    for (idx, mut entry) in grouped.into_values().enumerate() {
        if entry.taxable_minor < 0 || entry.line_total_minor < 0 {
            return Err(EngineError::Validation {
                code: "IRP_NEGATIVE_NET_LINE",
                message: format!(
                    "Netted IRP line for SAC '{}' has negative taxable/total value",
                    entry.sac_code
                ),
            });
        }
        entry.line_no = idx + 1;
        out.push(entry);
    }
    Ok(out)
}
