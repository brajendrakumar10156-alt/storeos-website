//! Integer volumetric weight, length+girth limits, greedy parcel packing & matrix slab calculator.

use crate::models::{ShippingOptionDto, SlabCalcBasis};
use crate::models_logistics::{PackableLineInput, PackageTypeDto, PlannedParcelDto};
use crate::validators::{validate_positive_dim_mm, validate_safe_paise, validate_volumetric_divisor};
use storeos_kernel::types::{EngineError, Paise, D1_MAX_SAFE_INT};

/// Computes exact ceiling integer volumetric grams from millimeter dimensions (`cm3 / divisor * 1000`).
pub fn compute_volumetric_grams(
    length_mm: i64,
    width_mm: i64,
    height_mm: i64,
    volumetric_divisor_cm3_per_kg: i64,
) -> Result<i64, EngineError> {
    if length_mm <= 0 || width_mm <= 0 || height_mm <= 0 {
        return Ok(0);
    }
    validate_positive_dim_mm(length_mm, "length_mm")?;
    validate_positive_dim_mm(width_mm, "width_mm")?;
    validate_positive_dim_mm(height_mm, "height_mm")?;
    let divisor = validate_volumetric_divisor(volumetric_divisor_cm3_per_kg)?;

    // grams = ceil(L_mm * W_mm * H_mm / (divisor * 1000)) * 1000?
    // Wait: L_cm * W_cm * H_cm / div_cm3_per_kg gives kg; in grams that is (L_mm*W_mm*H_mm) / divisor!
    // Check: 100mm x 100mm x 100mm = 1,000,000 mm3 = 1,000 cm3. With divisor 5000: 1000/5000 kg = 200g!
    // Wait: 1,000,000 / 5000 = 200g! Exact identity: grams = ceil((L_mm * W_mm * H_mm) / divisor)!
    let vol_mm3 = i128::from(length_mm)
        .checked_mul(i128::from(width_mm))
        .and_then(|v| v.checked_mul(i128::from(height_mm)))
        .ok_or(EngineError::MathOverflow)?;
    let div = i128::from(divisor);
    let grams = vol_mm3
        .checked_add(div - 1)
        .map(|n| n / div)
        .ok_or(EngineError::MathOverflow)?;
    i64::try_from(grams).map_err(|_| EngineError::MathOverflow)
}

/// Computes `longest_side + 2 * (other_two_sides)` in millimeters regardless of item orientation.
pub fn compute_length_plus_girth_mm(
    length_mm: i64,
    width_mm: i64,
    height_mm: i64,
) -> Result<i64, EngineError> {
    let mut dims = [length_mm.max(0), width_mm.max(0), height_mm.max(0)];
    dims.sort_unstable();
    let girth = dims[0]
        .checked_add(dims[1])
        .and_then(|s| s.checked_mul(2))
        .and_then(|g| g.checked_add(dims[2]))
        .ok_or(EngineError::MathOverflow)?;
    Ok(girth)
}

/// Greedy sequential parcel bin-packing enforcing carrier weight & girth limits per parcel.
pub fn plan_parcels(
    lines: &[PackableLineInput],
    box_spec: Option<&PackageTypeDto>,
    volumetric_divisor: i64,
    carrier_max_weight_grams: i64,
    carrier_max_l_plus_girth_mm: Option<i64>,
) -> Result<Vec<PlannedParcelDto>, EngineError> {
    validate_volumetric_divisor(volumetric_divisor)?;
    let effective_max_weight = match box_spec {
        Some(b) => b.max_weight_grams.min(carrier_max_weight_grams),
        None => carrier_max_weight_grams,
    };
    if effective_max_weight <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_PARCEL_WEIGHT_LIMIT",
            message: "Parcel weight limit must be > 0 grams".to_string(),
        });
    }
    let effective_girth_limit = match (box_spec.and_then(|b| b.max_l_plus_girth_mm), carrier_max_l_plus_girth_mm) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let tare = box_spec.map_or(0, |b| b.tare_weight_grams);

    struct OpenBox {
        net_grams: i64,
        vol_mm3: i128,
        max_len: i64,
        max_wid: i64,
        sum_hei: i64,
        line_ids: Vec<String>,
    }

    let mut boxes: Vec<OpenBox> = Vec::new();
    for line in lines {
        if line.quantity <= 0 {
            return Err(EngineError::Validation {
                code: "INVALID_LINE_QTY",
                message: "Packable line quantity must be positive".to_string(),
            });
        }
        let unit_wt = line.unit_weight_grams.max(0);
        let item_l_girth = compute_length_plus_girth_mm(line.length_mm, line.width_mm, line.height_mm)?;
        if unit_wt + tare > effective_max_weight {
            return Err(EngineError::Validation {
                code: "ITEM_EXCEEDS_PARCEL_WEIGHT_LIMIT",
                message: format!("Item '{}' exceeds max parcel weight {}g", line.sku, effective_max_weight),
            });
        }
        if let Some(glim) = effective_girth_limit
            && item_l_girth > glim
        {
            return Err(EngineError::Validation {
                code: "ITEM_EXCEEDS_PARCEL_GIRTH_LIMIT",
                message: format!("Item '{}' exceeds carrier L+girth limit {}mm", line.sku, glim),
            });
        }

        let item_vol_mm3 = i128::from(line.length_mm.max(0))
            * i128::from(line.width_mm.max(0))
            * i128::from(line.height_mm.max(0));

        for _ in 0..line.quantity {
            let can_fit_current = boxes.last().is_some_and(|cur| {
                let next_wt = cur.net_grams + unit_wt + tare;
                if next_wt > effective_max_weight {
                    return false;
                }
                if let Some(glim) = effective_girth_limit {
                    let nl = cur.max_len.max(line.length_mm);
                    let nw = cur.max_wid.max(line.width_mm);
                    let nh = cur.sum_hei + line.height_mm;
                    compute_length_plus_girth_mm(nl, nw, nh).is_ok_and(|g| g <= glim)
                } else {
                    true
                }
            });

            if !can_fit_current {
                boxes.push(OpenBox {
                    net_grams: 0,
                    vol_mm3: 0,
                    max_len: 0,
                    max_wid: 0,
                    sum_hei: 0,
                    line_ids: Vec::new(),
                });
            }
            if let Some(cur) = boxes.last_mut() {
                cur.net_grams = cur.net_grams.saturating_add(unit_wt);
                cur.vol_mm3 = cur.vol_mm3.saturating_add(item_vol_mm3);
                cur.max_len = cur.max_len.max(line.length_mm);
                cur.max_wid = cur.max_wid.max(line.width_mm);
                cur.sum_hei = cur.sum_hei.saturating_add(line.height_mm);
                if !cur.line_ids.iter().any(|id| id == &line.line_id) {
                    cur.line_ids.push(line.line_id.clone());
                }
            }
        }
    }

    let mut out = Vec::with_capacity(boxes.len());
    for (idx, b) in boxes.into_iter().enumerate() {
        let (l, w, h) = match box_spec {
            Some(spec) => (spec.length_mm, spec.width_mm, spec.height_mm),
            None => (b.max_len.max(10), b.max_wid.max(10), b.sum_hei.max(10)),
        };
        let vol_g = compute_volumetric_grams(l, w, h, volumetric_divisor)?;
        let gross_g = b.net_grams.saturating_add(tare);
        out.push(PlannedParcelDto {
            case_no: u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?,
            package_type_id: box_spec.map(|s| s.id.clone()),
            length_mm: l,
            width_mm: w,
            height_mm: h,
            net_weight_grams: b.net_grams,
            tare_weight_grams: tare,
            gross_weight_grams: gross_g,
            volumetric_grams: vol_g,
            chargeable_grams: gross_g.max(vol_g),
            line_ids: b.line_ids,
        });
    }
    Ok(out)
}

/// Evaluates Flat, MatrixSlab, Free-Over threshold & Contract Override shipping rate,
/// returning `(buyer_price, raw_carrier_cost)`.
#[allow(clippy::too_many_arguments)]
pub fn calculate_shipping_option_rate(
    opt: &ShippingOptionDto,
    order_subtotal: Paise,
    net_grams: i64,
    volumetric_grams: i64,
    chargeable_grams: i64,
    volume_cm3: i64,
    item_count: i64,
) -> Result<(Paise, Paise), EngineError> {
    if let Some(min_w) = opt.min_weight_grams
        && chargeable_grams < min_w
    {
        return Err(EngineError::Validation {
            code: "WEIGHT_BELOW_OPTION_MIN",
            message: format!("Chargeable weight {chargeable_grams}g below min {min_w}g"),
        });
    }
    if let Some(max_w) = opt.max_weight_grams
        && chargeable_grams > max_w
    {
        return Err(EngineError::Validation {
            code: "WEIGHT_ABOVE_OPTION_MAX",
            message: format!("Chargeable weight {chargeable_grams}g exceeds max {max_w}g"),
        });
    }
    if let Some(min_t) = opt.min_order_total_minor
        && order_subtotal.0 < min_t.0
    {
        return Err(EngineError::Validation {
            code: "ORDER_TOTAL_BELOW_SHIPPING_MIN",
            message: "Order total below minimum threshold for shipping option".to_string(),
        });
    }
    if let Some(max_t) = opt.max_order_total_minor
        && order_subtotal.0 > max_t.0
    {
        return Err(EngineError::Validation {
            code: "ORDER_TOTAL_ABOVE_SHIPPING_MAX",
            message: "Order total exceeds maximum threshold for shipping option".to_string(),
        });
    }

    if opt.is_locked_contract
        && let Some(ov) = opt.override_cost_minor
    {
        let p = validate_safe_paise(ov, "INVALID_CONTRACT_OVERRIDE")?;
        return Ok((p, p));
    }

    let raw_cost = if opt.slabs.is_empty() {
        opt.flat_amount_minor
    } else {
        evaluate_matching_slab(
            &opt.slabs,
            order_subtotal.0,
            net_grams,
            volumetric_grams,
            chargeable_grams,
            volume_cm3,
            item_count,
        )?
    };

    let buyer_price = match opt.free_over_minor {
        Some(free_thr) if order_subtotal.0 >= free_thr.0 => Paise(0),
        _ => raw_cost,
    };
    Ok((buyer_price, raw_cost))
}

fn evaluate_matching_slab(
    slabs: &[crate::models::ShippingPriceSlabDto],
    subtotal_minor: i64,
    net_grams: i64,
    volumetric_grams: i64,
    chargeable_grams: i64,
    volume_cm3: i64,
    item_count: i64,
) -> Result<Paise, EngineError> {
    let mut best_slab: Option<(&crate::models::ShippingPriceSlabDto, i64)> = None;
    for s in slabs {
        let metric = match s.calc_basis {
            SlabCalcBasis::Fixed => 0,
            SlabCalcBasis::NetTotal => subtotal_minor,
            SlabCalcBasis::NetWeight => net_grams,
            SlabCalcBasis::VolumetricWeight => volumetric_grams,
            SlabCalcBasis::ChargeableWeight => chargeable_grams,
            SlabCalcBasis::VolumeCm3 => volume_cm3,
            SlabCalcBasis::ItemCount => item_count,
        };
        let in_range = metric >= s.from_value_minor
            && s.to_value_minor.is_none_or(|upper| metric <= upper);
        if in_range {
            best_slab = Some((s, metric));
            break;
        }
    }
    let (slab, metric) = best_slab.ok_or_else(|| EngineError::Validation {
        code: "NO_MATCHING_SHIPPING_SLAB",
        message: "No shipping price slab matched parcel metrics".to_string(),
    })?;

    let excess = (metric - slab.from_value_minor).max(0);
    let step = slab.unit_step_minor.max(1);
    let units = if excess == 0 {
        0
    } else {
        (excess + step - 1) / step
    };
    let variable_fee = units
        .checked_mul(slab.per_unit_price_minor.0)
        .ok_or(EngineError::MathOverflow)?;
    let subtotal = slab
        .base_price_minor
        .0
        .checked_add(variable_fee)
        .ok_or(EngineError::MathOverflow)?;
    let margin = Paise(subtotal).mul_bps_half_up(u32::from(slab.margin_bps))?.0;
    let final_amt = subtotal
        .checked_add(margin)
        .and_then(|v| v.checked_add(slab.fixed_margin_minor))
        .ok_or(EngineError::MathOverflow)?
        .clamp(0, D1_MAX_SAFE_INT);
    Ok(Paise(final_amt))
}
