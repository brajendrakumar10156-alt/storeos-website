//! Per-tenant Data Encryption Key (DEK) envelope helpers wrapped under master KEK.

use crate::security::auth_tokens::{random_hex, seal_secret_v2, unseal_secret_v2};
use crate::types::{EngineError, SecretString, ShopId};
use zeroize::Zeroizing;

/// Generates a random 256-bit tenant DEK and seals it under the platform master KEK (`aad = dek:<shop_id>`).
pub fn generate_sealed_tenant_dek(
    master_kek: &SecretString,
    shop_id: &ShopId,
) -> Result<String, EngineError> {
    let raw_hex = Zeroizing::new(random_hex(32)?);
    let dek_secret = SecretString::new(raw_hex.to_string());
    seal_secret_v2(master_kek, &format!("dek:{shop_id}"), &dek_secret)
}

/// Seals a tenant-owned secret (webhook secret, payment secret, OAuth secret) using the shop's unsealed DEK.
pub fn seal_with_tenant_dek(
    master_kek: &SecretString,
    sealed_dek: &str,
    shop_id: &ShopId,
    record_aad: &str,
    plaintext: &SecretString,
) -> Result<String, EngineError> {
    let dek = unseal_secret_v2(master_kek, &format!("dek:{shop_id}"), sealed_dek)?;
    seal_secret_v2(&dek, &format!("{shop_id}:{record_aad}"), plaintext)
}

/// Unseals a tenant-owned secret via the shop's KEK-wrapped DEK.
pub fn unseal_with_tenant_dek(
    master_kek: &SecretString,
    sealed_dek: &str,
    shop_id: &ShopId,
    record_aad: &str,
    ciphertext: &str,
) -> Result<SecretString, EngineError> {
    let dek = unseal_secret_v2(master_kek, &format!("dek:{shop_id}"), sealed_dek)?;
    unseal_secret_v2(&dek, &format!("{shop_id}:{record_aad}"), ciphertext)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn tenant_dek_envelope_isolates_shops() {
        let master = SecretString::new("0123456789abcdef0123456789abcdef");
        let shop_a = ShopId::new();
        let shop_b = ShopId::new();
        let dek_a = generate_sealed_tenant_dek(&master, &shop_a).expect("dek_a");
        let plain = SecretString::new("whsec_live_12345");
        let enc = seal_with_tenant_dek(&master, &dek_a, &shop_a, "webhook:ep1", &plain).expect("seal");
        assert_eq!(
            unseal_with_tenant_dek(&master, &dek_a, &shop_a, "webhook:ep1", &enc).expect("unseal"),
            plain
        );
        assert!(unseal_with_tenant_dek(&master, &dek_a, &shop_b, "webhook:ep1", &enc).is_err());
    }
}
