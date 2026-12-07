//! Envelope PII encryption (`seal_secret_v2` bound to tenant+entity AAD),
//! tenant-keyed HMAC blind indexes for SQL equality lookups, masking, and fail-closed RBAC redaction.

use crate::models::{CompanyDto, CustomerAddressDto, CustomerDto};
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::sanitize::{mask_email_preview, mask_phone_last4};
use storeos_kernel::types::{
    Actor, CompanyId, CustomerAddressId, CustomerId, EngineError, SecretString, ShopId,
};
use storeos_mod_common::is_storefront_actor;

/// Holds tenant-isolated sealing master key and HMAC blind-index pepper key (`Zeroize` via `SecretString`).
#[derive(Clone)]
pub struct CustomerPiiKeys {
    pub master_seal_key: SecretString,
    pub blind_index_key: SecretString,
}

impl CustomerPiiKeys {
    pub fn try_new(
        master_seal_key: SecretString,
        blind_index_key: SecretString,
    ) -> Result<Self, EngineError> {
        if master_seal_key.expose_secret().len() < 16 {
            return Err(EngineError::Permanent(
                "master_seal_key must be >= 16 bytes".to_string(),
            ));
        }
        if blind_index_key.expose_secret().len() < 16 {
            return Err(EngineError::Permanent(
                "blind_index_key must be >= 16 bytes".to_string(),
            ));
        }
        Ok(Self {
            master_seal_key,
            blind_index_key,
        })
    }
}

pub fn blind_index_email(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    norm_email: &str,
) -> Result<String, EngineError> {
    let payload = format!("storeos:cust:email:v1:{shop_id}:{}", norm_email.trim().to_ascii_lowercase());
    compute_hmac_sha256_hex(keys.blind_index_key.expose_secret().as_bytes(), payload.as_bytes())
}

pub fn blind_index_phone(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    phone_e164: &str,
) -> Result<String, EngineError> {
    let payload = format!("storeos:cust:phone:v1:{shop_id}:{}", phone_e164.trim());
    compute_hmac_sha256_hex(keys.blind_index_key.expose_secret().as_bytes(), payload.as_bytes())
}

pub fn blind_index_gstin(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    gstin_upper: &str,
) -> Result<String, EngineError> {
    let payload = format!(
        "storeos:cust:gstin:v1:{shop_id}:{}",
        gstin_upper.trim().to_ascii_uppercase()
    );
    compute_hmac_sha256_hex(keys.blind_index_key.expose_secret().as_bytes(), payload.as_bytes())
}

pub fn hash_client_ip(keys: &CustomerPiiKeys, shop_id: &ShopId, raw_ip: &str) -> Result<String, EngineError> {
    let payload = format!("storeos:dpdp:ip:v1:{shop_id}:{}", raw_ip.trim());
    compute_hmac_sha256_hex(keys.blind_index_key.expose_secret().as_bytes(), payload.as_bytes())
}

pub fn mask_gstin_preview(gstin: &str) -> String {
    let trimmed = gstin.trim().to_ascii_uppercase();
    let total = trimmed.chars().count();
    if total < 6 {
        return "***".to_string();
    }
    let prefix: String = trimmed.chars().take(2).collect();
    let suffix: String = trimmed.chars().skip(total - 3).collect();
    format!("{prefix}**********{suffix}")
}

pub fn seal_customer_field(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    cust_id: &CustomerId,
    value: &str,
) -> Result<String, EngineError> {
    let aad = format!("{shop_id}:customer:{cust_id}");
    seal_secret_v2(&keys.master_seal_key, &aad, &SecretString::new(value.to_string()))
}

pub fn unseal_customer_field(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    cust_id: &CustomerId,
    sealed: &str,
) -> Result<String, EngineError> {
    let aad = format!("{shop_id}:customer:{cust_id}");
    let sec = unseal_secret_v2(&keys.master_seal_key, &aad, sealed)?;
    Ok(sec.expose_secret().to_string())
}

pub fn seal_address_phone(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    addr_id: &CustomerAddressId,
    phone_e164: &str,
) -> Result<String, EngineError> {
    let aad = format!("{shop_id}:customer_address:{addr_id}");
    seal_secret_v2(&keys.master_seal_key, &aad, &SecretString::new(phone_e164.to_string()))
}

pub fn unseal_address_phone(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    addr_id: &CustomerAddressId,
    sealed: &str,
) -> Result<String, EngineError> {
    let aad = format!("{shop_id}:customer_address:{addr_id}");
    let sec = unseal_secret_v2(&keys.master_seal_key, &aad, sealed)?;
    Ok(sec.expose_secret().to_string())
}

pub fn seal_company_gstin(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    comp_id: &CompanyId,
    gstin: &str,
) -> Result<String, EngineError> {
    let aad = format!("{shop_id}:company:{comp_id}");
    seal_secret_v2(&keys.master_seal_key, &aad, &SecretString::new(gstin.to_string()))
}

pub fn unseal_company_gstin(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    comp_id: &CompanyId,
    sealed: &str,
) -> Result<String, EngineError> {
    let aad = format!("{shop_id}:company:{comp_id}");
    let sec = unseal_secret_v2(&keys.master_seal_key, &aad, sealed)?;
    Ok(sec.expose_secret().to_string())
}

/// Checks whether `actor` may receive plaintext customer PII (`email`, `phone`, `gstin`).
/// Storefront callers ONLY see plaintext PII for their own authenticated `customer_id`;
/// staff without `customers_pii:read` / `is_owner` receive masked strings only.
pub fn can_view_customer_pii(actor: &Actor, target_cust_id: Option<&CustomerId>) -> bool {
    if is_storefront_actor(actor) {
        return match (actor.customer_id(), target_cust_id) {
            (Some(self_id), Some(target)) => self_id == target,
            _ => false,
        };
    }
    match actor {
        Actor::PlatformAdmin { .. }
        | Actor::MerchantMember { is_owner: true, .. }
        | Actor::SystemJob { .. } => true,
        Actor::MerchantMember { permissions, .. } | Actor::SecretApiKey { permissions, .. } => {
            permissions.iter().any(|p| {
                matches!(
                    p.as_str(),
                    "*" | "customer:*" | "customers_pii:read" | "customer:pii_read"
                )
            })
        }
        Actor::PublishableStorefront { .. }
        | Actor::WebhookVerifier { .. }
        | Actor::Rider { .. } => false,
    }
}

pub fn can_view_internal_risk_and_notes(actor: &Actor) -> bool {
    !is_storefront_actor(actor)
        && match actor {
            Actor::PlatformAdmin { .. }
            | Actor::MerchantMember { is_owner: true, .. }
            | Actor::SystemJob { .. } => true,
            Actor::MerchantMember { permissions, .. } | Actor::SecretApiKey { permissions, .. } => {
                permissions.iter().any(|p| {
                    matches!(
                        p.as_str(),
                        "*" | "customer:*" | "customer:write" | "customer:update" | "customers_pii:read"
                    )
                })
            }
            Actor::PublishableStorefront { .. }
            | Actor::WebhookVerifier { .. }
            | Actor::Rider { .. } => false,
        }
}

pub fn redact_customer_for_actor(actor: &Actor, dto: &mut CustomerDto) {
    if !can_view_customer_pii(actor, Some(&dto.id)) {
        dto.email = None;
        dto.phone = None;
        dto.gstin = None;
        dto.pan_number = None;
    }
    if !can_view_internal_risk_and_notes(actor) {
        dto.rto_risk_score = None;
        dto.rto_risk_notes = None;
        dto.internal_note = None;
        dto.private_metadata = None;
    }
}

pub fn redact_address_for_actor(actor: &Actor, dto: &mut CustomerAddressDto) {
    if !can_view_customer_pii(actor, dto.customer_id.as_ref()) {
        dto.phone = None;
    }
}

pub fn redact_company_for_actor(actor: &Actor, dto: &mut CompanyDto, is_member: bool) {
    let allow_pii = if is_storefront_actor(actor) {
        is_member
    } else {
        can_view_customer_pii(actor, None)
    };
    if !allow_pii {
        dto.gstin = None;
        dto.pan_number = None;
    }
}

pub fn format_email_masked(email: Option<&str>) -> Option<String> {
    email.map(mask_email_preview)
}

pub fn format_phone_masked(phone: Option<&str>) -> Option<String> {
    phone.map(mask_phone_last4)
}
