//! Canonical SHA-256 `CartContextHasher`, deterministic stock reservation lock ordering,
//! and currency/checksum-aware guest-to-customer merge planning (`storeos-cart`).

use crate::errors::CartModuleError;
use crate::models::{CartLineItemDto, HydratedCartDto};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use storeos_kernel::types::{CartLineItemId, EngineError, LocationId, VariantId};

/// Produces deterministic SHA-256 fingerprint over pricing-relevant cart state
/// (currency, addresses, tax override, sorted line items, shipping methods, and credits).
pub fn compute_cart_context_hash(hydrated: &HydratedCartDto) -> String {
    let mut hasher = Sha256::new();
    let c = &hydrated.cart;
    hasher.update(c.shop_id.as_str().as_bytes());
    hasher.update(b"|");
    hasher.update(c.id.as_str().as_bytes());
    hasher.update(b"|");
    hasher.update(c.currency_code.as_str().as_bytes());
    hasher.update(b"|");
    if let Some(ref reg) = c.region_id {
        hasher.update(reg.as_str().as_bytes());
    }
    hasher.update(b"|");
    if let Some(ref comp) = c.company_id {
        hasher.update(comp.as_str().as_bytes());
    }
    hasher.update(b"|");
    if let Some(ref loc) = c.preferred_stock_location_id {
        hasher.update(loc.as_str().as_bytes());
    }
    hasher.update(b"|");
    if let Some(ref tk) = c.tax_identifier_kind {
        hasher.update(tk.as_bytes());
    }
    hasher.update(b":");
    if let Some(ref tv) = c.tax_identifier_value {
        hasher.update(tv.as_bytes());
    }

    for addr in [&hydrated.shipping_address, &hydrated.billing_address] {
        hasher.update(b"|A:");
        if let Some(a) = addr {
            hasher.update(a.address_kind.to_string().as_bytes());
            hasher.update(b":");
            hasher.update(a.country_code.as_bytes());
            hasher.update(b":");
            hasher.update(a.province.as_deref().unwrap_or("").as_bytes());
            hasher.update(b":");
            hasher.update(a.postal_code.as_deref().unwrap_or("").as_bytes());
            hasher.update(b":");
            hasher.update(a.address_1.as_deref().unwrap_or("").as_bytes());
        }
    }

    let mut lines_sorted: Vec<&CartLineItemDto> = hydrated.items.iter().collect();
    lines_sorted.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    for item in lines_sorted {
        hasher.update(b"|L:");
        hasher.update(item.id.as_str().as_bytes());
        hasher.update(b":");
        hasher.update(item.variant_id.as_ref().map_or("", |v| v.as_str()).as_bytes());
        hasher.update(b":");
        hasher.update(item.seller_id.as_ref().map_or("", |s| s.as_str()).as_bytes());
        hasher.update(b":");
        hasher.update(item.quantity.to_string().as_bytes());
        hasher.update(b":");
        hasher.update(item.unit_price_minor.to_string().as_bytes());
        hasher.update(b":");
        hasher.update(if item.is_tax_inclusive { b"1" } else { b"0" });
        hasher.update(b":");
        hasher.update(item.line_checksum_sha256.as_bytes());

        let mut adjs: Vec<(&str, i64)> = item
            .adjustments
            .iter()
            .map(|a| (a.id.as_str(), a.amount_minor))
            .collect();
        adjs.sort_unstable();
        for (aid, amt) in adjs {
            hasher.update(b"|LA:");
            hasher.update(aid.as_bytes());
            hasher.update(b"=");
            hasher.update(amt.to_string().as_bytes());
        }

        let mut taxes: Vec<(&str, i64, Option<i64>)> = item
            .tax_lines
            .iter()
            .map(|t| (t.id.as_str(), t.rate_ppm, t.amount_minor))
            .collect();
        taxes.sort_unstable();
        for (tid, rate, amt) in taxes {
            hasher.update(b"|LT:");
            hasher.update(tid.as_bytes());
            hasher.update(b"=");
            hasher.update(rate.to_string().as_bytes());
            hasher.update(b",");
            hasher.update(amt.unwrap_or(-1).to_string().as_bytes());
        }
    }

    let mut ships: Vec<_> = hydrated.shipping_methods.iter().collect();
    ships.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    for sm in ships {
        hasher.update(b"|S:");
        hasher.update(sm.id.as_str().as_bytes());
        hasher.update(b":");
        hasher.update(
            sm.shipping_option_id
                .as_ref()
                .map_or("", |s| s.as_str())
                .as_bytes(),
        );
        hasher.update(b":");
        hasher.update(
            sm.collection_point_id
                .as_ref()
                .map_or("", |s| s.as_str())
                .as_bytes(),
        );
        hasher.update(b":");
        hasher.update(sm.amount_minor.to_string().as_bytes());
    }

    let mut credits: Vec<_> = hydrated.credit_lines.iter().collect();
    credits.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    for cr in credits {
        hasher.update(b"|C:");
        hasher.update(cr.id.as_str().as_bytes());
        hasher.update(b":");
        hasher.update(cr.amount_minor.to_string().as_bytes());
    }

    hasher.update(b"|T:");
    hasher.update(hydrated.totals.total_minor.to_string().as_bytes());

    hex::encode(hasher.finalize())
}

/// Computes canonical line checksum used to isolate customized / personalized / gift-wrapped items.
pub fn compute_line_checksum_sha256(
    variant_id: Option<&VariantId>,
    seller_id: Option<&storeos_kernel::types::SellerId>,
    parent_line_item_id: Option<&CartLineItemId>,
    seed: Option<&str>,
    meta_json: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(variant_id.map_or("", |v| v.as_str()).as_bytes());
    hasher.update(b"|");
    hasher.update(seller_id.map_or("", |s| s.as_str()).as_bytes());
    hasher.update(b"|");
    hasher.update(parent_line_item_id.map_or("", |p| p.as_str()).as_bytes());
    hasher.update(b"|");
    hasher.update(seed.unwrap_or("").trim().as_bytes());
    hasher.update(b"|");
    hasher.update(meta_json.as_bytes());
    hex::encode(hasher.finalize())
}

/// Deterministic deadlock-free lock key ordering over variants + preferred stock locations.
pub fn sort_stock_lock_keys(
    items: &[CartLineItemDto],
    preferred_location: Option<&LocationId>,
) -> Vec<String> {
    let loc = preferred_location.map_or("default", |l| l.as_str());
    let mut keys: BTreeMap<String, ()> = BTreeMap::new();
    for item in items {
        if let Some(ref vid) = item.variant_id {
            keys.insert(format!("inv_lock:{}:{loc}", vid.as_str()), ());
        }
    }
    keys.into_keys().collect()
}

#[derive(Clone, Debug)]
pub struct MergePlanItemUpdate {
    pub target_line_id: CartLineItemId,
    pub new_quantity: i64,
}

#[derive(Clone, Debug)]
pub struct CartMergePlan<'a> {
    pub line_updates: Vec<MergePlanItemUpdate>,
    pub line_inserts: Vec<(&'a CartLineItemDto, i64)>,
}

/// Plans deterministic guest-to-customer line item merge under strict currency & checksum isolation.
pub fn plan_cart_merge<'a>(
    guest_cart: &'a HydratedCartDto,
    customer_cart: &HydratedCartDto,
    cap_to_max_purchase: bool,
) -> Result<CartMergePlan<'a>, EngineError> {
    if guest_cart.cart.currency_code != customer_cart.cart.currency_code {
        return Err(CartModuleError::Validation {
            code: "CART_MERGE_CURRENCY_MISMATCH",
            message: format!(
                "Cannot merge cart in {} into cart in {}",
                guest_cart.cart.currency_code, customer_cart.cart.currency_code
            ),
        }
        .into());
    }

    type LineMergeKey<'a> = (Option<&'a str>, &'a str, bool);
    type LineMergeVal<'a> = (&'a CartLineItemId, i64, Option<i64>);
    let mut existing_by_key: HashMap<LineMergeKey<'_>, LineMergeVal<'_>> = HashMap::new();
    for item in &customer_cart.items {
        let vkey = item.variant_id.as_ref().map(|v| v.as_str());
        let key = (vkey, item.line_checksum_sha256.as_str(), item.is_custom_price);
        existing_by_key.insert(key, (&item.id, item.quantity, item.max_purchase));
    }

    let mut line_updates = Vec::new();
    let mut line_inserts = Vec::new();

    for g_item in &guest_cart.items {
        let vkey = g_item.variant_id.as_ref().map(|v| v.as_str());
        let key = (vkey, g_item.line_checksum_sha256.as_str(), g_item.is_custom_price);
        if g_item.variant_id.is_some()
            && !g_item.is_custom_price
            && let Some((target_id, existing_qty, existing_max)) = existing_by_key.get(&key).copied()
        {
            let mut sum_qty = existing_qty
                .checked_add(g_item.quantity)
                .ok_or(EngineError::MathOverflow)?;
            if cap_to_max_purchase
                && let Some(max_q) = existing_max.or(g_item.max_purchase)
                && sum_qty > max_q
            {
                sum_qty = max_q.max(existing_qty);
            }
            line_updates.push(MergePlanItemUpdate {
                target_line_id: target_id.clone(),
                new_quantity: sum_qty,
            });
        } else {
            let mut qty = g_item.quantity;
            if cap_to_max_purchase
                && let Some(max_q) = g_item.max_purchase
                && qty > max_q
            {
                qty = max_q;
            }
            line_inserts.push((g_item, qty));
        }
    }

    Ok(CartMergePlan {
        line_updates,
        line_inserts,
    })
}
