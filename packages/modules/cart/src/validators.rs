//! Domain validation, salted SHA-256 token hashing, purchase step bounds, MRP cap,
//! India pincode + GSTIN/tax-id rules, and storefront anti-tamper guards for `storeos-cart`.

use crate::errors::CartModuleError;
use crate::inputs::UpsertCartAddressInput;
use crate::models::{AddressKind, CartRecordDto, CartStatus};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use storeos_kernel::security::hmac::constant_time_eq;
use storeos_kernel::types::{Actor, CurrencyCode, CustomerId, EngineError, Paise, RequestContext, ShopId};
use storeos_mod_common::{
    clean_metadata_map, is_storefront_actor, normalize_optional_clean, require_non_empty,
    validate_country_iso2_opt, validate_email_basic, validate_non_negative_paise,
};
use storeos_stock_location::lookup_india_pincode;

pub const DEFAULT_CART_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
pub const MAX_CART_TTL_MS: i64 = 90 * 24 * 60 * 60 * 1_000;
pub const MAX_LINE_QTY: i64 = 100_000;
pub const DEFAULT_LOCK_TTL_MS: i64 = 120_000;
pub const DEFAULT_COMPLETION_FENCE_MS: i64 = 120_000;

/// Tenant-salted SHA-256 hex digest preventing rainbow-table recovery across tenants.
pub fn shop_salted_sha256(shop_id: &ShopId, purpose: &str, secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(shop_id.as_str().as_bytes());
    hasher.update(b":");
    hasher.update(purpose.as_bytes());
    hasher.update(b":");
    hasher.update(secret.as_bytes());
    hex::encode(hasher.finalize())
}

/// Constant-time verification of guest session / recovery / reorder tokens against stored SHA-256 digest.
pub fn verify_shop_salted_token(
    shop_id: &ShopId,
    purpose: &str,
    candidate_plain: &str,
    stored_sha256: &str,
) -> bool {
    let computed = shop_salted_sha256(shop_id, purpose, candidate_plain.trim());
    constant_time_eq(computed.as_bytes(), stored_sha256.as_bytes())
}

/// Normalizes and validates cart session / recovery / reorder tokens.
pub fn validate_raw_token(raw: &str, code: &'static str, label: &str) -> Result<String, EngineError> {
    let clean = require_non_empty(raw, code, label, 160)?;
    if clean.len() < 8 {
        return Err(CartModuleError::Validation {
            code,
            message: format!("{label} must be at least 8 characters"),
        }
        .into());
    }
    Ok(clean)
}

/// Resolves authoritative customer ownership: storefront actors cannot spoof another customer ID.
pub fn resolve_cart_customer_id(
    actor: &Actor,
    requested: Option<&CustomerId>,
) -> Result<Option<CustomerId>, EngineError> {
    match actor {
        Actor::PublishableStorefront {
            customer_id: Some(auth_cust),
            ..
        } => {
            if let Some(req) = requested
                && req != auth_cust
            {
                return Err(EngineError::Forbidden {
                    resource: "store_cart".to_string(),
                    operation: "spoof_customer_id".to_string(),
                });
            }
            Ok(Some(auth_cust.clone()))
        }
        Actor::PublishableStorefront {
            customer_id: None, ..
        } => {
            if requested.is_some() {
                return Err(EngineError::Forbidden {
                    resource: "store_cart".to_string(),
                    operation: "guest_set_customer_id".to_string(),
                });
            }
            Ok(None)
        }
        _ => Ok(requested.cloned()),
    }
}

/// Enforces storefront caller possession via either authenticated ownership or guest session token.
pub fn authorize_cart_access(
    ctx: &RequestContext,
    cart: &CartRecordDto,
    guest_session_token: Option<&str>,
    operation: &'static str,
) -> Result<(), EngineError> {
    if !is_storefront_actor(&ctx.actor) {
        return Ok(());
    }
    if let Some(auth_cust) = ctx.actor.customer_id() {
        if cart.customer_id.as_ref() == Some(auth_cust) {
            return Ok(());
        }
        if cart.customer_id.is_none()
            && let (Some(plain), Some(stored)) = (guest_session_token, cart.session_token_sha256.as_deref())
            && verify_shop_salted_token(&ctx.shop_id, "cart-session", plain, stored)
        {
            return Ok(());
        }
        return Err(EngineError::Forbidden {
            resource: "store_cart".to_string(),
            operation: operation.to_string(),
        });
    }
    if cart.customer_id.is_some() {
        return Err(EngineError::Forbidden {
            resource: "store_cart".to_string(),
            operation: operation.to_string(),
        });
    }
    if let (Some(plain), Some(stored)) = (guest_session_token, cart.session_token_sha256.as_deref())
        && verify_shop_salted_token(&ctx.shop_id, "cart-session", plain, stored)
    {
        return Ok(());
    }
    Err(EngineError::Forbidden {
        resource: "store_cart".to_string(),
        operation: operation.to_string(),
    })
}

/// Blocks active completion claim reads/writes during checkout to enforce completion fencing.
pub fn ensure_completion_not_fenced(
    cart: &CartRecordDto,
    now_ms: i64,
    fence_ttl_ms: i64,
) -> Result<(), EngineError> {
    if cart.status == CartStatus::Completed {
        return Err(CartModuleError::Conflict {
            message: format!("Cart '{}' is already completed", cart.id),
        }
        .into());
    }
    if let Some(claimed_at) = cart.completion_claimed_at_ms
        && now_ms.saturating_sub(claimed_at) < fence_ttl_ms
    {
        return Err(CartModuleError::Conflict {
            message: format!("Cart '{}' completion currently in progress", cart.id),
        }
        .into());
    }
    Ok(())
}

/// Validates line quantity against MOQ (`min_purchase`), max bound, step increments, and D1 limits.
pub fn validate_line_quantity_and_bounds(
    qty: i64,
    min_purchase: i64,
    max_purchase: Option<i64>,
    purchase_steps: i64,
) -> Result<(), EngineError> {
    let min_p = min_purchase.max(1);
    let step = purchase_steps.max(1);
    if qty <= 0 || qty > MAX_LINE_QTY {
        return Err(CartModuleError::Validation {
            code: "INVALID_QUANTITY",
            message: format!("Quantity must be in 1..={MAX_LINE_QTY}"),
        }
        .into());
    }
    if qty < min_p {
        return Err(CartModuleError::Validation {
            code: "MOQ_NOT_MET",
            message: format!("Quantity {qty} is below minimum purchase quantity {min_p}"),
        }
        .into());
    }
    if let Some(max_p) = max_purchase {
        if max_p < min_p {
            return Err(CartModuleError::Validation {
                code: "INVALID_PURCHASE_BOUNDS",
                message: "max_purchase cannot be less than min_purchase".to_string(),
            }
            .into());
        }
        if qty > max_p {
            return Err(CartModuleError::Validation {
                code: "MAX_QTY_EXCEEDED",
                message: format!("Quantity {qty} exceeds max_purchase {max_p}"),
            }
            .into());
        }
    }
    if step > 1 && (qty - min_p) % step != 0 {
        return Err(CartModuleError::Validation {
            code: "INVALID_PURCHASE_STEP",
            message: format!("Quantity {qty} must increment by steps of {step} from {min_p}"),
        }
        .into());
    }
    Ok(())
}

/// Validates pricing anti-tamper rules, storefront `is_custom_price` block, and India Legal Metrology MRP ceiling.
pub fn validate_line_pricing(
    actor: &Actor,
    db_unit_price_minor: i64,
    client_submitted_unit_price_minor: Option<i64>,
    unit_mrp_minor: Option<i64>,
    is_custom_price: bool,
) -> Result<(), EngineError> {
    if is_custom_price && is_storefront_actor(actor) {
        return Err(EngineError::Forbidden {
            resource: "store_cart".to_string(),
            operation: "custom_price_forbidden_for_storefront".to_string(),
        });
    }
    if db_unit_price_minor < 0 {
        return Err(CartModuleError::Validation {
            code: "NEGATIVE_UNIT_PRICE",
            message: "Unit price cannot be negative".to_string(),
        }
        .into());
    }
    Paise(db_unit_price_minor).validate_d1_safe()?;
    if let Some(claimed) = client_submitted_unit_price_minor
        && claimed != db_unit_price_minor
    {
        return Err(EngineError::PriceTampered {
            expected_minor: db_unit_price_minor,
            got_minor: claimed,
        });
    }
    if let Some(mrp) = unit_mrp_minor {
        if mrp < 0 {
            return Err(CartModuleError::Validation {
                code: "INVALID_MRP",
                message: "MRP cannot be negative".to_string(),
            }
            .into());
        }
        Paise(mrp).validate_d1_safe()?;
        if db_unit_price_minor > mrp {
            return Err(CartModuleError::Validation {
                code: "PRICE_EXCEEDS_MRP",
                message: format!(
                    "Unit price {db_unit_price_minor} cannot exceed statutory MRP {mrp}"
                ),
            }
            .into());
        }
    }
    Ok(())
}

/// Validates India pincodes against `storeos-stock-location` bit-tree & international postal formats.
pub fn normalize_postal_for_currency_and_country(
    currency: CurrencyCode,
    country_code: Option<&str>,
    raw_postal: &str,
    is_cod_payment: bool,
    cod_blocked_pins: &HashSet<String>,
) -> Result<String, EngineError> {
    let trimmed = raw_postal.trim();
    let is_in = country_code.is_some_and(|c| c.eq_ignore_ascii_case("IN"))
        || (country_code.is_none() && currency == CurrencyCode::INR);
    if is_in {
        let blocked: Vec<String> = cod_blocked_pins.iter().cloned().collect();
        let info = lookup_india_pincode(trimmed, &blocked)?;
        if is_cod_payment && !info.cod_allowed {
            return Err(CartModuleError::Validation {
                code: "COD_NOT_ALLOWED_AT_PINCODE",
                message: format!("Cash on Delivery blocked at pincode {}", info.pincode),
            }
            .into());
        }
        return Ok(info.pincode);
    }
    require_non_empty(trimmed, "INVALID_POSTAL_CODE", "Postal code", 24)
}

/// Enforces paired rule: `kind` and `value` must both be sent when overriding cart tax identifier.
pub fn validate_paired_tax_identifier(
    kind: Option<&str>,
    value: Option<&str>,
) -> Result<Option<(String, String)>, EngineError> {
    match (kind, value) {
        (None, None) => Ok(None),
        (Some(k), Some(v)) => {
            let ck = require_non_empty(k, "INVALID_TAX_IDENTIFIER", "Tax identifier kind", 24)?
                .to_ascii_uppercase();
            let cv = require_non_empty(v, "INVALID_TAX_IDENTIFIER", "Tax identifier value", 48)?
                .to_ascii_uppercase();
            if ck == "GSTIN" && cv.len() != 15 {
                return Err(CartModuleError::Validation {
                    code: "INVALID_GSTIN_LENGTH",
                    message: "India GSTIN override must be exactly 15 characters".to_string(),
                }
                .into());
            }
            Ok(Some((ck, cv)))
        }
        _ => Err(CartModuleError::Validation {
            code: "TAX_IDENTIFIER_PAIR_REQUIRED",
            message: "Both tax_identifier_kind and tax_identifier_value must be supplied together"
                .to_string(),
        }
        .into()),
    }
}

pub fn validate_email_opt(raw: Option<String>) -> Result<Option<String>, EngineError> {
    match raw {
        Some(v) => {
            if v.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(validate_email_basic(&v, "INVALID_EMAIL")?))
            }
        }
        None => Ok(None),
    }
}

pub struct CleanCartAddress {
    pub kind: AddressKind,
    pub country_code: String,
    pub province: Option<String>,
    pub postal_code: Option<String>,
    pub company: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub address_1: Option<String>,
    pub address_2: Option<String>,
    pub city: Option<String>,
    pub phone: Option<String>,
    pub meta_json: String,
}

pub fn sanitize_address_input(
    kind: AddressKind,
    currency: CurrencyCode,
    input: &UpsertCartAddressInput,
    cod_blocked_pins: &HashSet<String>,
) -> Result<CleanCartAddress, EngineError> {
    let country = validate_country_iso2_opt(Some(input.country_code.clone()))?
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_COUNTRY",
            message: "Address country_code is required".to_string(),
        })?;
    let postal_code = match input.postal_code.as_deref() {
        Some(p) if !p.trim().is_empty() => Some(normalize_postal_for_currency_and_country(
            currency,
            Some(&country),
            p,
            false,
            cod_blocked_pins,
        )?),
        _ => None,
    };
    let (_, meta_json) = clean_metadata_map(Some(input.metadata.clone()))?;
    Ok(CleanCartAddress {
        kind,
        country_code: country,
        province: normalize_optional_clean(input.province.clone(), "INVALID_PROVINCE", "Province", 64)?,
        postal_code,
        company: normalize_optional_clean(input.company.clone(), "INVALID_COMPANY", "Company", 128)?,
        first_name: normalize_optional_clean(input.first_name.clone(), "INVALID_NAME", "First name", 80)?,
        last_name: normalize_optional_clean(input.last_name.clone(), "INVALID_NAME", "Last name", 80)?,
        address_1: normalize_optional_clean(input.address_1.clone(), "INVALID_ADDRESS", "Address 1", 256)?,
        address_2: normalize_optional_clean(input.address_2.clone(), "INVALID_ADDRESS", "Address 2", 256)?,
        city: normalize_optional_clean(input.city.clone(), "INVALID_CITY", "City", 96)?,
        phone: normalize_optional_clean(input.phone.clone(), "INVALID_PHONE", "Phone", 32)?,
        meta_json,
    })
}

pub fn validate_non_negative_minor(amt: i64, code: &'static str) -> Result<i64, EngineError> {
    validate_non_negative_paise(Paise(amt), code)
}
