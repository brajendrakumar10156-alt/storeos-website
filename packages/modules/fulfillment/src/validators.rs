//! Strict bounds, postal/EWB Rule 138, rule syntax, and URL SSRF validators (`storeos-fulfillment`).

use crate::models::{EwayTransportMode, EwayVehicleType, RuleOperator, SlabCalcBasis};
use crate::models_inputs::UpsertShippingPriceSlabInput;
use crate::models_logistics::{EwayBillPrecheckInput, EwayBillPrecheckResult};
use serde_json::Value;
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{EngineError, Paise, D1_MAX_SAFE_INT};
use storeos_mod_common::{require_non_empty, validate_clean_metadata};
use storeos_region::{find_country_seed, normalize_opt_gst_state_code_with_foreign};

pub const MAX_PARCEL_WEIGHT_GRAMS: i64 = 2_000_000; // up to 2,000kg B2B freight pallet
pub const MAX_STANDARD_PARCEL_GRAMS: i64 = 500_000;
pub const MAX_DIMENSION_MM: i64 = 10_000;
pub const DEFAULT_EWAY_THRESHOLD_MINOR: i64 = 5_000_000; // INR 50,000

pub fn validate_provider_id(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.contains("..")
        || trimmed.contains('/')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b':'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_FULFILLMENT_PROVIDER_ID",
            message: "Provider ID must be 1..=64 lowercase [a-z0-9_:-] characters".to_string(),
        });
    }
    Ok(trimmed)
}

pub fn validate_country_iso2(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    let seed = find_country_seed(clean).ok_or_else(|| EngineError::Validation {
        code: "INVALID_COUNTRY_CODE",
        message: format!("Unknown ISO-3166 country code '{clean}'"),
    })?;
    Ok(seed.iso_2.to_string())
}

pub fn normalize_opt_province(
    country_code: &str,
    raw: Option<&str>,
) -> Result<Option<String>, EngineError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if country_code.eq_ignore_ascii_case("IN") {
        return normalize_opt_gst_state_code_with_foreign(Some(val), true);
    }
    let clean = require_non_empty(val, "INVALID_PROVINCE_CODE", "Province code", 32)?;
    Ok(Some(clean.to_ascii_uppercase()))
}

pub fn validate_awb(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    if !(4..=64).contains(&clean.len())
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_AWB_NUMBER",
            message: "AWB number must be 4..=64 ASCII alphanumeric/'-'/'_' chars".to_string(),
        });
    }
    Ok(clean.to_string())
}

pub fn validate_safe_paise(val: Paise, code: &'static str) -> Result<Paise, EngineError> {
    if val.0 < 0 || val.0 > D1_MAX_SAFE_INT {
        return Err(EngineError::Validation {
            code,
            message: format!("Money value {} out of D1 safe non-negative bounds", val.0),
        });
    }
    Ok(val)
}

pub fn validate_positive_dim_mm(mm: i64, label: &str) -> Result<i64, EngineError> {
    if mm <= 0 || mm > MAX_DIMENSION_MM {
        return Err(EngineError::Validation {
            code: "INVALID_DIMENSION_MM",
            message: format!("{label} must be within 1..={MAX_DIMENSION_MM} mm"),
        });
    }
    Ok(mm)
}

pub fn validate_volumetric_divisor(div: i64) -> Result<i64, EngineError> {
    if !(1_000..=20_000).contains(&div) {
        return Err(EngineError::Validation {
            code: "INVALID_VOLUMETRIC_DIVISOR",
            message: "Volumetric divisor (cm3/kg) must lie in 1000..=20000".to_string(),
        });
    }
    Ok(div)
}

pub fn validate_json_metadata(val: &Value) -> Result<(), EngineError> {
    let map = val.as_object().ok_or_else(|| EngineError::Validation {
        code: "INVALID_METADATA_OBJECT",
        message: "Metadata must be a JSON object".to_string(),
    })?;
    validate_clean_metadata(map, "FORBIDDEN_METADATA_SECRET")?;
    Ok(())
}

pub fn validate_option_rule_syntax(
    attribute: &str,
    operator: RuleOperator,
    value: &Value,
) -> Result<(String, Value), EngineError> {
    let clean_attr = require_non_empty(attribute, "INVALID_RULE_ATTRIBUTE", "Rule attribute", 128)?;
    if matches!(operator, RuleOperator::In | RuleOperator::Nin) {
        let arr = value.as_array().ok_or_else(|| EngineError::Validation {
            code: "INVALID_RULE_VALUE_TYPE",
            message: "Rule operators IN/NIN require a JSON array value".to_string(),
        })?;
        if arr.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_RULE_VALUE_ARRAY",
                message: "Rule operators IN/NIN require at least one element".to_string(),
            });
        }
        let mut normalized = Vec::with_capacity(arr.len());
        for item in arr {
            if item.is_object() || item.is_array() || item.is_null() {
                return Err(EngineError::Validation {
                    code: "INVALID_RULE_VALUE_ELEMENT",
                    message: "Rule IN/NIN array items must be scalar string/number/bool".to_string(),
                });
            }
            normalized.push(scalar_json_to_string_value(item));
        }
        return Ok((clean_attr, Value::Array(normalized)));
    }
    if value.is_array() || value.is_object() || value.is_null() {
        return Err(EngineError::Validation {
            code: "INVALID_RULE_VALUE_TYPE",
            message: "Scalar rule operators require a scalar string, number, or boolean".to_string(),
        });
    }
    Ok((clean_attr, scalar_json_to_string_value(value)))
}

fn scalar_json_to_string_value(val: &Value) -> Value {
    match val {
        Value::Bool(b) => Value::String(if *b { "true" } else { "false" }.to_string()),
        Value::Number(n) => Value::String(n.to_string()),
        Value::String(s) => Value::String(s.clone()),
        _ => val.clone(),
    }
}

/// Validates that shipping price slabs do not overlap within each `calc_basis`, have positive steps,
/// and contain at most one open-ended upper bound (`to_value_minor = None`).
pub fn validate_non_overlapping_slabs(
    slabs: &[UpsertShippingPriceSlabInput],
) -> Result<(), EngineError> {
    use std::collections::BTreeMap;
    let mut by_basis: BTreeMap<String, Vec<(i64, Option<i64>)>> = BTreeMap::new();
    for s in slabs {
        if s.from_value_minor < 0 || s.from_value_minor > D1_MAX_SAFE_INT {
            return Err(EngineError::Validation {
                code: "INVALID_SLAB_RANGE",
                message: "Slab from_value_minor must be non-negative".to_string(),
            });
        }
        if let Some(to_v) = s.to_value_minor
            && (to_v < s.from_value_minor || to_v > D1_MAX_SAFE_INT)
        {
            return Err(EngineError::Validation {
                code: "INVALID_SLAB_RANGE",
                message: "Slab to_value_minor must be >= from_value_minor".to_string(),
            });
        }
        if s.unit_step_minor <= 0 || s.margin_bps > 10_000 {
            return Err(EngineError::Validation {
                code: "INVALID_SLAB_PRICING",
                message: "Slab unit_step_minor must be > 0 and margin_bps <= 10000".to_string(),
            });
        }
        let key = s.calc_basis.to_string();
        by_basis
            .entry(key)
            .or_default()
            .push((s.from_value_minor, s.to_value_minor));
    }

    for (basis, mut ranges) in by_basis {
        ranges.sort_by_key(|r| (r.0, r.1.unwrap_or(i64::MAX)));
        let open_count = ranges.iter().filter(|r| r.1.is_none()).count();
        if open_count > 1 {
            return Err(EngineError::Validation {
                code: "DUPLICATE_OPEN_SLAB",
                message: format!("Slab basis {basis} may have at most one open-ended upper slab"),
            });
        }
        for pair in ranges.windows(2) {
            let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            let prev_end = a.1.unwrap_or(i64::MAX);
            if b.0 <= prev_end {
                return Err(EngineError::Validation {
                    code: "OVERLAPPING_SHIPPING_SLABS",
                    message: format!(
                        "Overlapping shipping slabs in {basis}: prev_end={prev_end}, next_start={}",
                        b.0
                    ),
                });
            }
        }
        let _ = SlabCalcBasis::Fixed;
    }
    Ok(())
}

pub fn validate_carrier_endpoint_url(raw: &str) -> Result<String, EngineError> {
    validate_public_https_url(raw)
}

pub fn validate_pincode_6(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_PINCODE",
            message: "Indian PIN code must be 6 ASCII digits".to_string(),
        });
    }
    Ok(clean.to_string())
}

/// Validates Indian GST Rule 138 e-Waybill readiness across Goods, Stock Transfer Challans,
/// NIC 15-char Transporter IDs, Road `vehicle_no` (`R`/`O`), and Air/Rail/Ship `trans_doc_no`.
pub fn evaluate_eway_precheck(input: &EwayBillPrecheckInput) -> Result<EwayBillPrecheckResult, EngineError> {
    let d_pin = validate_pincode_6(&input.dispatch_pincode)?;
    let s_pin = validate_pincode_6(&input.delivery_pincode)?;
    if input.distance_km < 0 || (d_pin == s_pin && input.distance_km == 0) {
        return Err(EngineError::Validation {
            code: "EWAY_ZERO_DISTANCE_SAME_PIN",
            message: "NIC Rule 138 requires distance_km > 0 when dispatch and delivery PIN match".to_string(),
        });
    }

    let threshold = if input.threshold_minor.0 > 0 {
        input.threshold_minor.0
    } else {
        DEFAULT_EWAY_THRESHOLD_MINOR
    };
    let required = !input.all_services
        && !input.zero_gst_mode
        && (input.is_challan_stock_transfer || input.value_of_goods_minor.0 >= threshold);

    let mut notes = Vec::new();
    if let Some(ref tid) = input.transporter_id {
        let up = tid.trim().to_ascii_uppercase();
        if !up.is_empty() && (up.len() != 15 || !up.bytes().all(|b| b.is_ascii_alphanumeric())) {
            return Err(EngineError::Validation {
                code: "INVALID_TRANSPORTER_ID",
                message: "NIC Transporter ID / GSTIN must be 15 alphanumeric chars".to_string(),
            });
        }
    }

    let part_b_ready = match input.transport_mode {
        EwayTransportMode::Road => {
            let has_veh = input
                .vehicle_no
                .as_deref()
                .map(str::trim)
                .is_some_and(|v| v.len() >= 4);
            let has_tid = input
                .transporter_id
                .as_deref()
                .map(str::trim)
                .is_some_and(|t| t.len() == 15);
            if !has_veh && !has_tid {
                notes.push("Part-B pending: supply Road vehicle_no or 15-char transporter_id".into());
            }
            has_veh
        }
        EwayTransportMode::Rail | EwayTransportMode::Air | EwayTransportMode::Ship => {
            if matches!(input.transport_mode, EwayTransportMode::Ship)
                && input.vehicle_type == Some(EwayVehicleType::Regular)
            {
                notes.push("Ship mode requires OverDimensionalCargo (O) vehicleType".into());
            }
            let has_doc = input
                .trans_doc_no
                .as_deref()
                .map(str::trim)
                .is_some_and(|d| !d.is_empty());
            if !has_doc {
                notes.push("Rail/Air/Ship transport requires AWB/RR/BoL trans_doc_no".into());
            }
            has_doc
        }
        EwayTransportMode::InTransit => true,
    };

    Ok(EwayBillPrecheckResult {
        required,
        transaction_scope: if input.is_challan_stock_transfer {
            "DELIVERY_CHALLAN".to_string()
        } else {
            "TAX_INVOICE".to_string()
        },
        part_b_ready,
        validation_notes: notes,
    })
}
