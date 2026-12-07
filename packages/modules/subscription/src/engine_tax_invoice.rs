//! Pure integer & `rust_decimal` subscription tax invoice math (`storeos-subscription`),
//! reusing `storeos-tax::engine_calc` (`largest_remainder_split`, `extract_net_from_inclusive`,
//! `mul_ppm_half_up`) and `Paise::split_equal_cgst_sgst` (NIC odd-paisa invariant).

use crate::models::{PlanItemKind, SubscriptionItemDto};
use crate::models_ops::{HsnInvoiceSummaryEntry, SubscriptionInvoiceLineSnapshot};
use std::collections::BTreeMap;
use storeos_kernel::types::{
    EngineError, Paise, ProductId, ShopId, SubscriptionId, SubscriptionItemId,
};
use storeos_tax::engine_calc::{
    extract_net_from_inclusive, largest_remainder_split, mul_ppm_half_up,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputedSubscriptionBill {
    pub subtotal_minor: Paise,
    pub discount_minor: Paise,
    pub late_fee_minor: Paise,
    pub taxable_minor: Paise,
    pub cgst_minor: Paise,
    pub sgst_minor: Paise,
    pub igst_minor: Paise,
    pub cess_minor: Paise,
    pub round_off_minor: i64,
    pub invoice_total_minor: Paise,
    pub proration_credit_applied_minor: Paise,
    pub total_due_minor: Paise,
    pub supply_type: &'static str,
    pub lines: Vec<SubscriptionInvoiceLineSnapshot>,
    pub hsn_summary: Vec<HsnInvoiceSummaryEntry>,
}

pub fn format_subscription_invoice_number(prefix: &str, fy_label: &str, seq: i64) -> String {
    let p = prefix.trim();
    let clean_prefix = if p.is_empty() { "SUB" } else { p };
    format!("{clean_prefix}/{fy_label}/{seq:04}")
}

#[allow(clippy::too_many_arguments)]
pub fn compute_subscription_bill(
    items: &[SubscriptionItemDto],
    discount_bps: u32,
    tax_inclusive: bool,
    seller_state_code: &str,
    buyer_state_code: &str,
    force_zero_gst: bool,
    late_fee_bps: u32,
    available_credit_minor: Paise,
) -> Result<ComputedSubscriptionBill, EngineError> {
    let active_items: Vec<&SubscriptionItemDto> = items.iter().filter(|i| i.is_active).collect();
    if active_items.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_SUBSCRIPTION_ITEMS",
            message: "Subscription bill requires at least one active item".to_string(),
        });
    }
    let mut line_gross_weights = Vec::with_capacity(active_items.len());
    let mut subtotal_acc: i64 = 0;
    for it in &active_items {
        let line_gross = it.unit_amount_minor.checked_mul_qty(it.qty)?;
        subtotal_acc = subtotal_acc
            .checked_add(line_gross.0)
            .ok_or(EngineError::MathOverflow)?;
        let _ = Paise(subtotal_acc).validate_d1_safe()?;
        line_gross_weights.push(line_gross.0);
    }
    let subtotal_minor = Paise(subtotal_acc);
    let discount_minor = if discount_bps > 0 {
        subtotal_minor.mul_bps_half_up(discount_bps)?.0.min(subtotal_acc)
    } else {
        0
    };
    let line_discounts = largest_remainder_split(discount_minor, &line_gross_weights)?;

    let is_interstate = !seller_state_code.trim().eq_ignore_ascii_case(buyer_state_code.trim());
    let mut has_nonzero_gst = false;
    let mut hsn_map: BTreeMap<(String, bool, u32), HsnInvoiceSummaryEntry> = BTreeMap::new();
    let mut lines_out = Vec::with_capacity(active_items.len());

    let (mut taxable_sum, mut cgst_sum, mut sgst_sum, mut igst_sum, mut round_off_sum) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64);

    for (idx, it) in active_items.iter().enumerate() {
        let gross = line_gross_weights.get(idx).copied().unwrap_or(0);
        let disc = line_discounts.get(idx).copied().unwrap_or(0);
        let after_disc = gross.checked_sub(disc).ok_or(EngineError::MathOverflow)?;
        let eff_bps = if force_zero_gst { 0 } else { it.gst_rate_bps };
        let rate_ppm = i64::from(eff_bps) * 100;

        let (taxable, cgst, sgst, igst, round_off) = if rate_ppm == 0 {
            (after_disc, 0, 0, 0, 0)
        } else {
            has_nonzero_gst = true;
            let (base, raw_tax) = if tax_inclusive {
                let net = extract_net_from_inclusive(after_disc, rate_ppm)?;
                (net, after_disc.checked_sub(net).ok_or(EngineError::MathOverflow)?)
            } else {
                let tax = mul_ppm_half_up(after_disc, rate_ppm)?;
                (after_disc, tax)
            };
            if is_interstate {
                (base, 0, 0, raw_tax, 0)
            } else {
                let (c, s, ro) = Paise::split_equal_cgst_sgst(Paise(raw_tax))?;
                (base, c.0, s.0, 0, ro.0)
            }
        };

        let line_total = taxable + cgst + sgst + igst + round_off;
        taxable_sum = taxable_sum.checked_add(taxable).ok_or(EngineError::MathOverflow)?;
        cgst_sum = cgst_sum.checked_add(cgst).ok_or(EngineError::MathOverflow)?;
        sgst_sum = sgst_sum.checked_add(sgst).ok_or(EngineError::MathOverflow)?;
        igst_sum = igst_sum.checked_add(igst).ok_or(EngineError::MathOverflow)?;
        round_off_sum = round_off_sum.checked_add(round_off).ok_or(EngineError::MathOverflow)?;

        let key = (it.hsn_sac_code.clone(), it.is_service, eff_bps);
        let entry = hsn_map.entry(key).or_insert_with(|| HsnInvoiceSummaryEntry {
            hsn_sac_code: it.hsn_sac_code.clone(),
            is_service: it.is_service,
            gst_rate_bps: eff_bps,
            taxable_minor: 0,
            cgst_minor: 0,
            sgst_minor: 0,
            igst_minor: 0,
            total_tax_minor: 0,
        });
        entry.taxable_minor += taxable;
        entry.cgst_minor += cgst;
        entry.sgst_minor += sgst;
        entry.igst_minor += igst;
        entry.total_tax_minor += cgst + sgst + igst + round_off;

        lines_out.push(SubscriptionInvoiceLineSnapshot {
            title: it.title.clone(),
            hsn_sac_code: it.hsn_sac_code.clone(),
            is_service: it.is_service,
            qty: it.qty,
            unit_amount_minor: it.unit_amount_minor.0,
            discount_minor: disc,
            taxable_minor: taxable,
            gst_rate_bps: eff_bps,
            cgst_minor: cgst,
            sgst_minor: sgst,
            igst_minor: igst,
            cess_minor: 0,
            round_off_minor: round_off,
            total_minor: line_total,
        });
    }

    let base_grand = taxable_sum
        .checked_add(cgst_sum)
        .and_then(|v| v.checked_add(sgst_sum))
        .and_then(|v| v.checked_add(igst_sum))
        .and_then(|v| v.checked_add(round_off_sum))
        .ok_or(EngineError::MathOverflow)?;
    let late_fee_minor = if late_fee_bps > 0 {
        Paise(base_grand).mul_bps_half_up(late_fee_bps)?.0
    } else {
        0
    };
    let invoice_total = Paise(base_grand.checked_add(late_fee_minor).ok_or(EngineError::MathOverflow)?)
        .validate_d1_safe()?;
    let applied_credit = available_credit_minor.0.clamp(0, invoice_total.0);
    let total_due = invoice_total.0 - applied_credit;

    let supply_type = if force_zero_gst || !has_nonzero_gst {
        "ZERO_TAX"
    } else if is_interstate {
        "INTERSTATE_IGST"
    } else {
        "INTRASTATE_CGST_SGST"
    };

    Ok(ComputedSubscriptionBill {
        subtotal_minor,
        discount_minor: Paise(discount_minor),
        late_fee_minor: Paise(late_fee_minor),
        taxable_minor: Paise(taxable_sum),
        cgst_minor: Paise(cgst_sum),
        sgst_minor: Paise(sgst_sum),
        igst_minor: Paise(igst_sum),
        cess_minor: Paise::ZERO,
        round_off_minor: round_off_sum,
        invoice_total_minor: invoice_total,
        proration_credit_applied_minor: Paise(applied_credit),
        total_due_minor: Paise(total_due),
        supply_type,
        lines: lines_out,
        hsn_summary: hsn_map.into_values().collect(),
    })
}

/// Computes a single synthetic invoice/charge bill for Setup Fee or Proration Upgrade Delta.
#[allow(clippy::too_many_arguments)]
pub fn compute_synthetic_charge_bill(
    shop_id: &ShopId,
    sub_id: &SubscriptionId,
    product_id: Option<ProductId>,
    title: &str,
    hsn_sac_code: &str,
    is_service: bool,
    gst_rate_bps: u32,
    amount_minor: Paise,
    tax_inclusive: bool,
    seller_state_code: &str,
    buyer_state_code: &str,
    force_zero_gst: bool,
    available_credit_minor: Paise,
) -> Result<ComputedSubscriptionBill, EngineError> {
    let synthetic = SubscriptionItemDto {
        id: SubscriptionItemId::new(),
        shop_id: shop_id.clone(),
        subscription_id: sub_id.clone(),
        plan_item_id: None,
        item_kind: PlanItemKind::BaseItem,
        product_id,
        variant_id: None,
        title: title.to_string(),
        hsn_sac_code: hsn_sac_code.to_string(),
        is_service,
        qty: 1,
        unit_amount_minor: amount_minor,
        gst_rate_bps,
        is_active: true,
    };
    compute_subscription_bill(
        &[synthetic],
        0,
        tax_inclusive,
        seller_state_code,
        buyer_state_code,
        force_zero_gst,
        0,
        available_credit_minor,
    )
}
