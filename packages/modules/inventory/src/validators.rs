//! Validation, normalization, D1-safe quantity bounds, and canonical lock ordering helpers.

use crate::inputs::RegisterDropshipSupplierInput;
use storeos_kernel::types::{EngineError, InventoryItemId, LinearizableKey, Paise, ShopId, D1_MAX_SAFE_INT};
use storeos_mod_common::{require_non_empty, validate_non_negative_paise};
pub use storeos_mod_common::{
    actor_label_for_audit, clean_metadata_map, escape_like_query, merge_clean_metadata,
    normalize_optional_clean, normalize_sku, validate_country_iso2_opt, validate_hs_code_opt,
};

pub const DEFAULT_RESERVATION_TTL_MS: i64 = 10 * 60 * 1_000;
pub const MAX_RESERVATION_TTL_MS: i64 = 365 * 24 * 60 * 60 * 1_000;
pub const MAX_REAP_BATCH: usize = 100;

pub fn validate_non_negative_qty(qty: i64, code: &'static str) -> Result<i64, EngineError> {
    if !(0..=D1_MAX_SAFE_INT).contains(&qty) {
        return Err(EngineError::Validation {
            code,
            message: "Quantity must be between 0 and D1 safe integer limit".to_string(),
        });
    }
    Ok(qty)
}

pub fn validate_positive_qty(qty: i64, code: &'static str) -> Result<i64, EngineError> {
    if qty <= 0 || qty > D1_MAX_SAFE_INT {
        return Err(EngineError::Validation {
            code,
            message: "Quantity must be strictly positive and D1-safe".to_string(),
        });
    }
    Ok(qty)
}

pub fn validate_non_zero_delta(delta: i64) -> Result<i64, EngineError> {
    if delta == 0 || delta.saturating_abs() > D1_MAX_SAFE_INT {
        return Err(EngineError::Validation {
            code: "INVALID_STOCK_DELTA",
            message: "Stock adjustment delta must be non-zero and D1-safe".to_string(),
        });
    }
    Ok(delta)
}

pub fn validate_reservation_expiry_ms(now_ms: i64, ttl_ms: Option<i64>) -> Result<i64, EngineError> {
    let resolved_ttl = ttl_ms.unwrap_or(DEFAULT_RESERVATION_TTL_MS);
    if resolved_ttl <= 0 || resolved_ttl > MAX_RESERVATION_TTL_MS {
        return Err(EngineError::Validation {
            code: "INVALID_RESERVE_TTL",
            message: "Reservation TTL must be between 1ms and 365 days".to_string(),
        });
    }
    let expires_at = now_ms
        .checked_add(resolved_ttl)
        .ok_or(EngineError::MathOverflow)?;
    Paise(expires_at).as_d1_safe_i64()?;
    Ok(expires_at)
}

/// Builds deduplicated, sorted lock keys (`LinearizableKey::InventoryReserve`) so concurrent
/// multi-item checkouts acquire locks in identical global order and never AB-BA deadlock.
pub fn canonicalize_item_lock_keys(
    shop_id: &ShopId,
    item_ids: &[InventoryItemId],
) -> Result<Vec<LinearizableKey>, EngineError> {
    let mut unique_ids: Vec<InventoryItemId> = item_ids.to_vec();
    unique_ids.sort();
    unique_ids.dedup();
    if unique_ids.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_LOCK_KEYS",
            message: "At least one inventory_item_id is required".to_string(),
        });
    }
    Ok(unique_ids
        .into_iter()
        .map(|item_id| LinearizableKey::InventoryReserve {
            shop_id: shop_id.clone(),
            item_id,
        })
        .collect())
}

pub fn validate_dropship_supplier(req: &RegisterDropshipSupplierInput) -> Result<String, EngineError> {
    let name = require_non_empty(&req.name, "INVALID_SUPPLIER_NAME", "Supplier name", 96)?;
    if matches!(
        req.supplier_mode,
        crate::models::SupplierMode::DropshipLocal
    ) && req.auto_confirm_orders
    {
        return Err(EngineError::Validation {
            code: "UNSAFE_COD_AUTOCONFIRM",
            message: "Auto-confirming local dropship COD orders spikes RTO and is blocked"
                .to_string(),
        });
    }
    for bps in [
        req.on_time_rate_bps,
        req.cancellation_rate_bps,
        req.dissatisfaction_rate_bps,
        req.rto_rate_bps,
    ] {
        if bps > 10_000 {
            return Err(EngineError::Validation {
                code: "INVALID_SUPPLIER_BPS",
                message: "Supplier rate basis points must stay <= 10000".to_string(),
            });
        }
    }
    if req.on_time_rate_bps < 5_000 || req.rto_rate_bps > 4_500 {
        return Err(EngineError::Validation {
            code: "LOW_RELIABILITY_SUPPLIER",
            message: "Supplier failed minimum SLA floor (on_time >= 50%, rto <= 45%)".to_string(),
        });
    }
    Ok(name)
}

pub fn compute_dropship_margin(
    supplier_cost: Paise,
    selling_price: Paise,
    estimated_ad_cpa: Paise,
    estimated_rto_shipping: Paise,
) -> Result<crate::models::DropshipMarginVerdict, EngineError> {
    let cost = validate_non_negative_paise(supplier_cost, "INVALID_SUPPLIER_COST")?;
    let sell = validate_non_negative_paise(selling_price, "INVALID_SELLING_PRICE")?;
    validate_non_negative_paise(estimated_ad_cpa, "INVALID_AD_CPA")?;
    validate_non_negative_paise(estimated_rto_shipping, "INVALID_RTO_COST")?;

    if sell <= 0 || sell < cost {
        return Err(EngineError::Validation {
            code: "DROPSHIP_PRICE_BELOW_COST",
            message: format!(
                "Selling price ({sell} minor) cannot be below supplier cost ({cost} minor)"
            ),
        });
    }
    let gross_margin = selling_price.checked_sub(supplier_cost)?;
    let gross_margin_bps = ((gross_margin.0 as i128 * 10_000) / sell as i128) as u32;
    let estimated_net_margin = gross_margin
        .checked_sub(estimated_ad_cpa)?
        .checked_sub(estimated_rto_shipping)?;
    Ok(crate::models::DropshipMarginVerdict {
        supplier_cost,
        selling_price,
        gross_margin,
        gross_margin_bps,
        estimated_net_margin,
        meets_60pct_target: gross_margin_bps >= 6_000,
    })
}
