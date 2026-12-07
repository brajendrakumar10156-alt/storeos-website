//! Pure validation, Legal Metrology compliance, smart-rule evaluation, custom schema checks,
//! and purchase-step math for `storeos-product`.

use crate::inputs::SmartCandidateSnapshot;
use crate::models::{CustomFieldType, CustomSchemaFieldDto, MatchMode, ProductStatus, SmartRule};
use serde_json::{Map, Value};
use storeos_kernel::types::{EngineError, Paise, D1_MAX_SAFE_INT};
use storeos_mod_common::{
    normalize_optional_clean, sanitize_safe_image_url, sanitize_slug,
    validate_country_iso2_opt, validate_non_negative_paise,
};

pub const MAX_CATEGORY_DEPTH: usize = 8;
pub const MAX_VARIANT_MATRIX: usize = 250;

pub fn can_transition_status(from: ProductStatus, to: ProductStatus) -> bool {
    if from == to {
        return true;
    }
    matches!(
        (from, to),
        (
            ProductStatus::Draft,
            ProductStatus::Proposed | ProductStatus::Active | ProductStatus::Archived
        ) | (
            ProductStatus::Proposed,
            ProductStatus::Active | ProductStatus::Rejected | ProductStatus::Draft
        ) | (
            ProductStatus::Rejected,
            ProductStatus::Draft | ProductStatus::Proposed
        ) | (
            ProductStatus::Active,
            ProductStatus::Archived | ProductStatus::Draft
        ) | (ProductStatus::Archived, ProductStatus::Draft | ProductStatus::Active)
    )
}

pub fn validate_mrp_opt(mrp: Option<Paise>) -> Result<Option<i64>, EngineError> {
    let Some(val) = mrp else { return Ok(None) };
    let clean = validate_non_negative_paise(val, "INVALID_MRP_PAISE")?;
    Ok(Some(clean))
}

pub fn validate_positive_dim_opt(
    val: Option<i64>,
    code: &'static str,
    label: &str,
) -> Result<Option<i64>, EngineError> {
    let Some(n) = val else { return Ok(None) };
    if !(0..=D1_MAX_SAFE_INT).contains(&n) {
        return Err(EngineError::Validation {
            code,
            message: format!("{label} must be between 0 and D1 safe integer limit"),
        });
    }
    Ok(Some(n))
}

pub fn validate_l10n_in_legal_metrology(
    origin_country: Option<&str>,
    importer_info: Option<&str>,
    manufacturer_info: Option<&str>,
    enforce_importer_for_imports: bool,
) -> Result<(), EngineError> {
    if !enforce_importer_for_imports {
        return Ok(());
    }
    let Some(country) = origin_country else {
        return Ok(());
    };
    if country != "IN" && importer_info.is_none() {
        return Err(EngineError::Validation {
            code: "MISSING_IMPORTER_FOR_ORIGIN",
            message: "Products imported from outside India must declare Legal Metrology importer_info".to_string(),
        });
    }
    if country == "IN" && manufacturer_info.is_some_and(|m| m.trim().is_empty()) {
        return Err(EngineError::Validation {
            code: "INVALID_MANUFACTURER_INFO",
            message: "Manufacturer info cannot be blank when provided".to_string(),
        });
    }
    Ok(())
}

pub fn normalize_release_window(
    release_at_ms: Option<i64>,
    discontinue_at_ms: Option<i64>,
) -> Result<(Option<i64>, Option<i64>), EngineError> {
    if let (Some(start), Some(end)) = (release_at_ms, discontinue_at_ms)
        && end <= start
    {
        return Err(EngineError::Validation {
            code: "INVALID_RELEASE_WINDOW",
            message: "discontinue_at_ms must be strictly after release_at_ms".to_string(),
        });
    }
    Ok((release_at_ms, discontinue_at_ms))
}

pub fn normalize_opt_image_url(raw: Option<String>, code: &'static str) -> Result<Option<String>, EngineError> {
    let Some(val) = raw else { return Ok(None) };
    if val.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(sanitize_safe_image_url(&val, code)?))
}

pub fn normalize_product_handle(raw: Option<String>, fallback_title: &str) -> Result<String, EngineError> {
    let candidate = raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_title);
    sanitize_slug(candidate, "INVALID_PRODUCT_HANDLE", 120)
}

pub fn validate_purchase_step_bounds(
    min_purchase: Option<i64>,
    max_purchase: Option<i64>,
    purchase_steps: Option<i64>,
) -> Result<(i64, Option<i64>, i64), EngineError> {
    let min = min_purchase.unwrap_or(1);
    let steps = purchase_steps.unwrap_or(1);
    if !(1..=10_000).contains(&min) {
        return Err(EngineError::Validation {
            code: "INVALID_MIN_PURCHASE",
            message: "min_purchase must be 1..=10000".to_string(),
        });
    }
    if !(1..=1_000).contains(&steps) {
        return Err(EngineError::Validation {
            code: "INVALID_PURCHASE_STEPS",
            message: "purchase_steps must be 1..=1000".to_string(),
        });
    }
    if let Some(max) = max_purchase
        && (max < min || max > D1_MAX_SAFE_INT)
    {
        return Err(EngineError::Validation {
            code: "INVALID_MAX_PURCHASE",
            message: "max_purchase must be >= min_purchase and D1-safe".to_string(),
        });
    }
    Ok((min, max_purchase, steps))
}

/// Computes step-aligned purchasable maximum (`floor((max - min) / step) * step + min`) from catalog rules.
pub fn compute_aligned_max_purchase(min_purchase: i64, max_purchase: Option<i64>, steps: i64, available_stock: Option<i64>, is_closeout: bool) -> i64 {
    let raw_max = match (max_purchase, available_stock, is_closeout) {
        (Some(m), Some(stk), true) => m.min(stk),
        (None, Some(stk), true) => stk,
        (Some(m), _, _) => m,
        (None, Some(stk), false) => stk.max(min_purchase),
        (None, None, _) => 100,
    };
    if raw_max < min_purchase || steps <= 0 {
        return 0;
    }
    let aligned = ((raw_max - min_purchase) / steps) * steps + min_purchase;
    aligned.max(0)
}

pub fn evaluate_smart_rules(
    rules: &[SmartRule],
    match_mode: MatchMode,
    candidate: &SmartCandidateSnapshot,
) -> bool {
    if rules.is_empty() {
        return false;
    }
    let matches_rule = |rule: &SmartRule| -> bool {
        match rule {
            SmartRule::TagEquals(tag) => candidate
                .tags
                .iter()
                .any(|t| t.eq_ignore_ascii_case(tag.trim())),
            SmartRule::TypeEquals(kind) => candidate
                .product_type
                .as_deref()
                .is_some_and(|pt| pt.eq_ignore_ascii_case(kind.trim())),
            SmartRule::VendorEquals(v) => candidate
                .vendor
                .as_deref()
                .is_some_and(|cv| cv.eq_ignore_ascii_case(v.trim())),
            SmartRule::PriceLtPaise(max) => candidate.min_price_paise < *max,
            SmartRule::PriceGtPaise(min) => candidate.min_price_paise > *min,
            SmartRule::InventoryStockGt(qty) => candidate.available_stock > *qty,
        }
    };
    match match_mode {
        MatchMode::All => rules.iter().all(matches_rule),
        MatchMode::Any => rules.iter().any(matches_rule),
    }
}

pub fn validate_custom_column_key(raw: &str) -> Result<String, EngineError> {
    let key = raw.trim().to_ascii_lowercase();
    let valid_first = key.bytes().next().is_some_and(|b| b.is_ascii_lowercase());
    let valid_rest = key
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !valid_first || !valid_rest || key.len() < 2 || key.len() > 40 {
        return Err(EngineError::Validation {
            code: "INVALID_CUSTOM_COLUMN_KEY",
            message: "Custom column key must be 2..=40 chars starting with a-z (a-z, 0-9, _)".to_string(),
        });
    }
    if matches!(
        key.as_str(),
        "id" | "shop_id" | "version" | "deleted_at_ms" | "created_at_ms" | "updated_at_ms"
    ) {
        return Err(EngineError::Validation {
            code: "RESERVED_CUSTOM_COLUMN_KEY",
            message: format!("Column key '{key}' is reserved by system schema"),
        });
    }
    Ok(key)
}

pub fn validate_custom_fields_against_schema(
    raw: Option<Map<String, Value>>,
    schema: &[CustomSchemaFieldDto],
) -> Result<(Map<String, Value>, String), EngineError> {
    let Some(map) = raw else {
        return Ok((Map::new(), "{}".to_string()));
    };
    if schema.is_empty() && !map.is_empty() {
        return Err(EngineError::Validation {
            code: "UNREGISTERED_CUSTOM_FIELDS",
            message: "Custom fields require registering schema columns first".to_string(),
        });
    }
    let mut clean = Map::new();
    for (k, v) in map {
        let Some(field) = schema.iter().find(|f| f.column_key == k) else {
            return Err(EngineError::Validation {
                code: "UNKNOWN_CUSTOM_FIELD",
                message: format!("Custom column '{k}' is not registered in shop schema"),
            });
        };
        match field.field_type {
            CustomFieldType::Text => {
                let s = v.as_str().ok_or_else(|| EngineError::Validation {
                    code: "INVALID_CUSTOM_FIELD_TYPE",
                    message: format!("Custom column '{k}' expects TEXT string"),
                })?;
                if s.len() > 512 {
                    return Err(EngineError::Validation {
                        code: "CUSTOM_FIELD_TOO_LONG",
                        message: format!("Custom column '{k}' exceeds 512 chars"),
                    });
                }
            }
            CustomFieldType::Integer => {
                let n = v.as_i64().ok_or_else(|| EngineError::Validation {
                    code: "INVALID_CUSTOM_FIELD_TYPE",
                    message: format!("Custom column '{k}' expects INTEGER"),
                })?;
                if n.saturating_abs() > D1_MAX_SAFE_INT {
                    return Err(EngineError::Validation {
                        code: "CUSTOM_FIELD_OVERFLOW",
                        message: format!("Custom column '{k}' exceeds D1 integer limit"),
                    });
                }
            }
            CustomFieldType::Boolean => {
                if !v.is_boolean() {
                    return Err(EngineError::Validation {
                        code: "INVALID_CUSTOM_FIELD_TYPE",
                        message: format!("Custom column '{k}' expects BOOLEAN"),
                    });
                }
            }
            CustomFieldType::Url => {
                let s = v.as_str().ok_or_else(|| EngineError::Validation {
                    code: "INVALID_CUSTOM_FIELD_TYPE",
                    message: format!("Custom column '{k}' expects safe URL string"),
                })?;
                let _ = sanitize_safe_image_url(s, "INVALID_CUSTOM_URL")?;
            }
        }
        clean.insert(k, v);
    }
    let json = serde_json::to_string(&clean).map_err(|e| EngineError::Permanent(e.to_string()))?;
    Ok((clean, json))
}

pub fn canonical_pair_order(a: &str, b: &str) -> Result<(String, String), EngineError> {
    if a == b {
        return Err(EngineError::Validation {
            code: "SELF_EXCLUSION_INVALID",
            message: "Cannot exclude an option value against itself".to_string(),
        });
    }
    if a < b {
        Ok((a.to_string(), b.to_string()))
    } else {
        Ok((b.to_string(), a.to_string()))
    }
}

pub type OriginComplianceFields = (Option<String>, Option<String>, Option<String>, Option<String>);

pub fn validate_origin_and_importer(
    origin_country: Option<String>,
    manufacturer_info: Option<String>,
    packer_info: Option<String>,
    importer_info: Option<String>,
    enforce_import_rule: bool,
) -> Result<OriginComplianceFields, EngineError> {
    let country = validate_country_iso2_opt(origin_country)?;
    let manufacturer = normalize_optional_clean(
        manufacturer_info,
        "INVALID_MANUFACTURER",
        "Manufacturer info",
        240,
    )?;
    let packer = normalize_optional_clean(packer_info, "INVALID_PACKER", "Packer info", 240)?;
    let importer =
        normalize_optional_clean(importer_info, "INVALID_IMPORTER", "Importer info", 240)?;
    validate_l10n_in_legal_metrology(
        country.as_deref(),
        importer.as_deref(),
        manufacturer.as_deref(),
        enforce_import_rule,
    )?;
    Ok((country, manufacturer, packer, importer))
}
