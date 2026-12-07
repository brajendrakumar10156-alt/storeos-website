//! Multi-seller coverage validation, digital/dropship isolation & greedy warehouse split planner.

use crate::engine_packaging::compute_volumetric_grams;
use crate::models::ShippingOptionDto;
use crate::models_logistics::{FulfillmentGroupPlan, QuotableCartLine, QuotableLocationInventory};
use std::collections::{BTreeMap, BTreeSet};
use storeos_kernel::types::{DropshipSupplierId, EngineError, SellerId, ShippingProfileId};

/// Validates multi-seller invariant: every shippable seller line item has an eligible shipping option
/// covering that seller AND matching the item's `shipping_profile_id` when set.
pub fn validate_seller_shipping_coverage(
    lines: &[QuotableCartLine],
    eligible_options: &[&ShippingOptionDto],
) -> Result<(), EngineError> {
    let mut seller_options: BTreeMap<Option<SellerId>, Vec<&ShippingOptionDto>> = BTreeMap::new();
    for opt in eligible_options {
        seller_options
            .entry(opt.seller_id.clone())
            .or_default()
            .push(*opt);
    }

    for line in lines {
        if !line.requires_shipping {
            continue;
        }
        let matching_opts = seller_options
            .get(&line.seller_id)
            .or_else(|| seller_options.get(&None));

        let Some(opts) = matching_opts else {
            return Err(EngineError::Validation {
                code: "MISSING_SELLER_SHIPPING_COVERAGE",
                message: format!(
                    "No eligible shipping option covers seller line '{}' ({})",
                    line.sku,
                    line.seller_id
                        .as_ref()
                        .map_or("platform", |s| s.as_str())
                ),
            });
        };

        if let Some(ref prof_id) = line.shipping_profile_id {
            let prof_ok = opts
                .iter()
                .any(|o| o.shipping_profile_id.as_ref().is_none_or(|p| p == prof_id));
            if !prof_ok {
                return Err(EngineError::Validation {
                    code: "MISSING_SHIPPING_PROFILE_COVERAGE",
                    message: format!(
                        "No shipping option satisfies required profile '{}' for SKU '{}'",
                        prof_id, line.sku
                    ),
                });
            }
        }
    }
    Ok(())
}

type DropshipGroupKey = (Option<SellerId>, DropshipSupplierId, Option<ShippingProfileId>);
type DropshipGroupMap<'a> = BTreeMap<DropshipGroupKey, Vec<&'a QuotableCartLine>>;

/// Splits cart lines cleanly into: (a) digital-only non-shippable groups, (b) isolated
/// DropshipSupplier groups (`stock_dropshipping` invariant), and (c) minimal-split warehouse groups.
pub fn plan_fulfillment_groups(
    lines: &[QuotableCartLine],
    locations: &[QuotableLocationInventory],
    volumetric_divisor: i64,
) -> Result<Vec<FulfillmentGroupPlan>, EngineError> {
    let mut plans = Vec::new();
    let mut digital_by_seller: BTreeMap<Option<SellerId>, Vec<(String, i64)>> = BTreeMap::new();
    let mut dropship_groups: DropshipGroupMap<'_> = BTreeMap::new();
    let mut warehouse_by_seller_profile: BTreeMap<
        (Option<SellerId>, Option<ShippingProfileId>),
        Vec<&QuotableCartLine>,
    > = BTreeMap::new();

    for line in lines {
        if !line.requires_shipping {
            digital_by_seller
                .entry(line.seller_id.clone())
                .or_default()
                .push((line.line_id.clone(), line.quantity));
            continue;
        }
        if let Some(ref ds_id) = line.dropship_supplier_id {
            dropship_groups
                .entry((
                    line.seller_id.clone(),
                    ds_id.clone(),
                    line.shipping_profile_id.clone(),
                ))
                .or_default()
                .push(line);
        } else {
            warehouse_by_seller_profile
                .entry((line.seller_id.clone(), line.shipping_profile_id.clone()))
                .or_default()
                .push(line);
        }
    }

    for (seller_id, qty_list) in digital_by_seller {
        plans.push(FulfillmentGroupPlan {
            seller_id,
            dropship_supplier_id: None,
            location_id: None,
            shipping_profile_id: None,
            is_digital_only: true,
            has_backorder: false,
            chargeable_grams: 0,
            parcel_count: 0,
            line_quantities: qty_list,
        });
    }

    for ((seller_id, ds_id, prof_id), ds_lines) in dropship_groups {
        let mut wt = 0i64;
        let mut lq = Vec::with_capacity(ds_lines.len());
        for l in ds_lines {
            let vol = compute_volumetric_grams(l.length_mm, l.width_mm, l.height_mm, volumetric_divisor)?;
            let ch = l.unit_weight_grams.max(0).max(vol).saturating_mul(l.quantity.max(1));
            wt = wt.saturating_add(ch);
            lq.push((l.line_id.clone(), l.quantity));
        }
        plans.push(FulfillmentGroupPlan {
            seller_id,
            dropship_supplier_id: Some(ds_id),
            location_id: None,
            shipping_profile_id: prof_id,
            is_digital_only: false,
            has_backorder: false,
            chargeable_grams: wt,
            parcel_count: 1,
            line_quantities: lq,
        });
    }

    let mut ranked_locs: Vec<&QuotableLocationInventory> = locations.iter().collect();
    ranked_locs.sort_by_key(|l| {
        (
            !l.is_intra_state_gst,
            !l.is_default,
            l.priority_rank,
            l.location_id.as_str().to_string(),
        )
    });

    for ((seller_id, prof_id), group_lines) in warehouse_by_seller_profile {
        allocate_across_locations(
            seller_id,
            prof_id,
            &group_lines,
            &ranked_locs,
            volumetric_divisor,
            &mut plans,
        )?;
    }

    Ok(plans)
}

fn allocate_across_locations(
    seller_id: Option<SellerId>,
    shipping_profile_id: Option<ShippingProfileId>,
    group_lines: &[&QuotableCartLine],
    ranked_locs: &[&QuotableLocationInventory],
    volumetric_divisor: i64,
    out: &mut Vec<FulfillmentGroupPlan>,
) -> Result<(), EngineError> {
    let mut remaining: BTreeMap<&str, i64> = group_lines
        .iter()
        .map(|l| (l.line_id.as_str(), l.quantity.max(0)))
        .collect();
    let line_by_id: BTreeMap<&str, &QuotableCartLine> = group_lines
        .iter()
        .map(|l| (l.line_id.as_str(), *l))
        .collect();

    if ranked_locs.is_empty() {
        return Ok(());
    }

    for loc in ranked_locs {
        let stock_map: BTreeMap<&str, i64> = loc
            .on_hand_by_line
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        let mut allocated = Vec::new();
        let mut total_chargeable = 0i64;
        for l in group_lines {
            let need = remaining.get(l.line_id.as_str()).copied().unwrap_or(0);
            if need <= 0 {
                continue;
            }
            let avail = stock_map.get(l.line_id.as_str()).copied().unwrap_or(0).max(0);
            let take = need.min(avail);
            if take > 0 {
                if let Some(slot) = remaining.get_mut(l.line_id.as_str()) {
                    *slot -= take;
                }
                let vol = compute_volumetric_grams(l.length_mm, l.width_mm, l.height_mm, volumetric_divisor)?;
                let item_wt = l.unit_weight_grams.max(0).max(vol).saturating_mul(take);
                total_chargeable = total_chargeable.saturating_add(item_wt);
                allocated.push((l.line_id.clone(), take));
            }
        }
        if !allocated.is_empty() {
            out.push(FulfillmentGroupPlan {
                seller_id: seller_id.clone(),
                dropship_supplier_id: None,
                location_id: Some(loc.location_id.clone()),
                shipping_profile_id: shipping_profile_id.clone(),
                is_digital_only: false,
                has_backorder: false,
                chargeable_grams: total_chargeable,
                parcel_count: 1,
                line_quantities: allocated,
            });
        }
    }

    // Quantity backorder splitter parity: leftover quantities become an explicit backorder split.
    let mut backorder_lines = Vec::new();
    let mut backorder_wt = 0i64;
    let seen: BTreeSet<&str> = remaining.keys().copied().collect();
    for lid in seen {
        let need = remaining.get(lid).copied().unwrap_or(0);
        if need > 0
            && let Some(line) = line_by_id.get(lid)
        {
            let vol = compute_volumetric_grams(
                line.length_mm,
                line.width_mm,
                line.height_mm,
                volumetric_divisor,
            )?;
            backorder_wt = backorder_wt
                .saturating_add(line.unit_weight_grams.max(0).max(vol).saturating_mul(need));
            backorder_lines.push((line.line_id.clone(), need));
        }
    }
    if !backorder_lines.is_empty() {
        out.push(FulfillmentGroupPlan {
            seller_id,
            dropship_supplier_id: None,
            location_id: ranked_locs.first().map(|l| l.location_id.clone()),
            shipping_profile_id,
            is_digital_only: false,
            has_backorder: true,
            chargeable_grams: backorder_wt,
            parcel_count: 1,
            line_quantities: backorder_lines,
        });
    }
    Ok(())
}
