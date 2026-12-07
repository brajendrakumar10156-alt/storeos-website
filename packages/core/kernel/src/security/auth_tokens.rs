//! CSPRNG OTP/random helpers, PBKDF2 password hashing, HMAC OTP digests, RFC 6238 TOTP,
//! and domain-separated Encrypt-then-MAC `SecretString` sealing (`zero_indexing`).

use crate::security::hmac::{
    compute_hmac_sha256_hex, constant_time_eq, decode_base64_standard, verify_hmac_sha256_hex,
};
use crate::types::{EngineError, SecretString, ShopId};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

type HmacSha1 = Hmac<Sha1>;
type HmacSha256 = Hmac<Sha256>;

pub const DEFAULT_PASSWORD_ROUNDS: u32 = 4_096;
pub const MIN_STRONG_PASSWORD_LEN: usize = 12;
pub const MAX_STRONG_PASSWORD_LEN: usize = 70;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasswordKdfProfile {
    /// Memory-hard Argon2id tuned to stay within Edge Worker memory/CPU envelopes (`4 MiB`, `t=1`).
    #[default]
    Argon2idEdge,
    /// OWASP standard Argon2id (`19 MiB`, `t=2`) for paid Workers / native runtimes.
    Argon2idStandard,
    /// Fast PBKDF2-HMAC-SHA256 (`4_096` rounds) for constrained `10ms` free-tier isolates.
    Pbkdf2Sha256,
}

/// Validates password length (`min..=max`), zero whitespace, and optional 4-class complexity
/// (uppercase, lowercase, digit, special character) before hashing.
pub fn validate_strong_password(
    password: &SecretString,
    min_len: usize,
    max_len: usize,
    require_complexity: bool,
) -> Result<(), EngineError> {
    let raw = password.expose_secret();
    let char_count = raw.chars().count();
    if char_count < min_len || char_count > max_len {
        return Err(EngineError::Validation {
            code: "WEAK_PASSWORD_LENGTH",
            message: format!("Password must be between {min_len} and {max_len} characters"),
        });
    }
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    let mut has_special = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            return Err(EngineError::Validation {
                code: "INVALID_PASSWORD_WHITESPACE",
                message: "Password cannot contain whitespace characters".to_string(),
            });
        }
        has_upper |= ch.is_uppercase();
        has_lower |= ch.is_lowercase();
        has_digit |= ch.is_numeric();
        has_special |= !ch.is_alphanumeric();
    }
    if require_complexity && !(has_upper && has_lower && has_digit && has_special) {
        return Err(EngineError::Validation {
            code: "WEAK_PASSWORD_COMPLEXITY",
            message: "Password must include uppercase, lowercase, numeric, and special characters"
                .to_string(),
        });
    }
    Ok(())
}

pub fn random_bytes(len: usize) -> Result<Vec<u8>, EngineError> {
    if len == 0 || len > 4096 {
        return Err(EngineError::Validation {
            code: "INVALID_RANDOM_LEN",
            message: "Random byte length must be in 1..=4096".to_string(),
        });
    }
    let mut buf = vec![0_u8; len];
    getrandom::getrandom(&mut buf)
        .map_err(|e| EngineError::Permanent(format!("CSPRNG failure: {e}")))?;
    Ok(buf)
}

pub fn random_hex(num_bytes: usize) -> Result<String, EngineError> {
    Ok(hex::encode(random_bytes(num_bytes)?))
}

/// Unbiased 6-digit OTP returned directly as redacted `SecretString` (never printed in logs).
pub fn generate_6digit_otp() -> Result<SecretString, EngineError> {
    const MODULUS: u32 = 1_000_000;
    let rejection_limit = (u32::MAX / MODULUS) * MODULUS;
    let mut raw = [0_u8; 4];
    for _ in 0..32 {
        getrandom::getrandom(&mut raw)
            .map_err(|e| EngineError::Permanent(format!("CSPRNG u32 failure: {e}")))?;
        let val = u32::from_le_bytes(raw);
        if val < rejection_limit {
            return Ok(SecretString::new(format!("{:06}", val % MODULUS)));
        }
    }
    Err(EngineError::Permanent(
        "CSPRNG rejection sampling exceeded retry budget".to_string(),
    ))
}

fn pbkdf2_hmac_sha256_block1(password: &[u8], salt: &[u8], rounds: u32) -> Result<[u8; 32], EngineError> {
    if !(1_000..=100_000).contains(&rounds) {
        return Err(EngineError::Validation {
            code: "INVALID_KDF_ROUNDS",
            message: "Password KDF rounds must be in 1000..=100000".to_string(),
        });
    }
    let mut mac = HmacSha256::new_from_slice(password)
        .map_err(|_| EngineError::Permanent("HMAC key init failed".to_string()))?;
    mac.update(salt);
    mac.update(&1_u32.to_be_bytes());
    let mut u_prev = Zeroizing::new(<[u8; 32]>::from(mac.finalize().into_bytes()));
    let mut dk = Zeroizing::new(*u_prev);

    for _ in 1..rounds {
        let mut round_mac = HmacSha256::new_from_slice(password)
            .map_err(|_| EngineError::Permanent("HMAC round init failed".to_string()))?;
        round_mac.update(&*u_prev);
        *u_prev = round_mac.finalize().into_bytes().into();
        for (acc, byte) in dk.iter_mut().zip(u_prev.iter()) {
            *acc ^= *byte;
        }
    }
    Ok(*dk)
}

pub fn hash_password_stretched(
    password: &SecretString,
    salt_hex: &str,
    rounds: u32,
) -> Result<String, EngineError> {
    let raw_pw = password.expose_secret();
    if !(8..=128).contains(&raw_pw.len()) {
        return Err(EngineError::Validation {
            code: "INVALID_PASSWORD",
            message: "Password must be 8..=128 bytes".to_string(),
        });
    }
    let salt = hex::decode(salt_hex.trim()).map_err(|_| EngineError::Validation {
        code: "INVALID_SALT",
        message: "Password salt must be valid hex".to_string(),
    })?;
    if salt.len() < 16 {
        return Err(EngineError::Validation {
            code: "WEAK_SALT",
            message: "Password salt must be at least 16 bytes".to_string(),
        });
    }
    let dk = pbkdf2_hmac_sha256_block1(raw_pw.as_bytes(), &salt, rounds)?;
    Ok(format!("pbkdf2_sha256_v1${rounds}${}${}", hex::encode(&salt), hex::encode(dk)))
}

pub fn hash_password(password: &SecretString) -> Result<String, EngineError> {
    let salt_hex = random_hex(16)?;
    hash_password_stretched(password, &salt_hex, DEFAULT_PASSWORD_ROUNDS)
}

/// Hashes a secret/password using Argon2id PHC (`$argon2id$...`) or PBKDF2-SHA256 by profile.
pub fn hash_password_with_profile(
    password: &SecretString,
    profile: PasswordKdfProfile,
) -> Result<String, EngineError> {
    let raw_pw = password.expose_secret();
    if !(8..=128).contains(&raw_pw.len()) {
        return Err(EngineError::Validation {
            code: "INVALID_PASSWORD",
            message: "Password must be 8..=128 bytes".to_string(),
        });
    }
    match profile {
        PasswordKdfProfile::Pbkdf2Sha256 => hash_password(password),
        PasswordKdfProfile::Argon2idEdge | PasswordKdfProfile::Argon2idStandard => {
            let salt_raw = Zeroizing::new(random_bytes(16)?);
            let salt = SaltString::encode_b64(&salt_raw)
                .map_err(|_| EngineError::Permanent("Argon2 salt encode failed".to_string()))?;
            let (m_cost, t_cost) = match profile {
                PasswordKdfProfile::Argon2idEdge => (4_096, 1),
                PasswordKdfProfile::Argon2idStandard => (19_456, 2),
                PasswordKdfProfile::Pbkdf2Sha256 => unreachable!(),
            };
            let params = Params::new(m_cost, t_cost, 1, Some(32))
                .map_err(|_| EngineError::Permanent("Invalid Argon2id parameters".to_string()))?;
            let ctx = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
            let phc = ctx
                .hash_password(raw_pw.as_bytes(), &salt)
                .map_err(|_| EngineError::Permanent("Argon2id hashing failed".to_string()))?;
            Ok(phc.to_string())
        }
    }
}

pub fn verify_password_stretched(password: &SecretString, encoded_hash: &str) -> Result<(), EngineError> {
    let raw_pw = password.expose_secret();
    if raw_pw.is_empty() || raw_pw.len() > 128 {
        return Err(EngineError::Unauthorized("Invalid email or password".to_string()));
    }
    let trimmed = encoded_hash.trim();
    if trimmed.starts_with("$argon2") {
        let parsed = PasswordHash::new(trimmed)
            .map_err(|_| EngineError::Unauthorized("Invalid password credential format".to_string()))?;
        return Argon2::default()
            .verify_password(raw_pw.as_bytes(), &parsed)
            .map_err(|_| EngineError::Unauthorized("Invalid email or password".to_string()));
    }
    let mut parts = trimmed.split('$');
    let (Some("pbkdf2_sha256_v1"), Some(rounds_str), Some(salt_hex), Some(dk_hex), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(EngineError::Unauthorized("Invalid password credential format".to_string()));
    };
    let rounds = rounds_str
        .parse::<u32>()
        .map_err(|_| EngineError::Unauthorized("Malformed KDF rounds".to_string()))?;
    let salt = hex::decode(salt_hex)
        .map_err(|_| EngineError::Unauthorized("Malformed credential salt".to_string()))?;
    let expected_dk = hex::decode(dk_hex)
        .map_err(|_| EngineError::Unauthorized("Malformed credential digest".to_string()))?;
    let actual_dk = pbkdf2_hmac_sha256_block1(raw_pw.as_bytes(), &salt, rounds)?;
    if constant_time_eq(&actual_dk, &expected_dk) {
        Ok(())
    } else {
        Err(EngineError::Unauthorized("Invalid email or password".to_string()))
    }
}

pub fn compute_otp_digest_hex(
    shop_id: &ShopId,
    target: &str,
    otp_code: &SecretString,
    pepper: &SecretString,
) -> Result<String, EngineError> {
    let clean = otp_code.expose_secret().trim();
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_OTP_FORMAT",
            message: "OTP must be 6 ASCII digits".to_string(),
        });
    }
    let msg = format!("storeos_otp_v2:{shop_id}:{}:{clean}", target.trim().to_ascii_lowercase());
    compute_hmac_sha256_hex(pepper.expose_secret().as_bytes(), msg.as_bytes())
}

pub fn verify_otp_digest_hex(
    shop_id: &ShopId,
    target: &str,
    otp_code: &SecretString,
    pepper: &SecretString,
    stored_hex: &str,
) -> Result<(), EngineError> {
    let expected = hex::decode(stored_hex.trim())
        .map_err(|_| EngineError::Unauthorized("Malformed OTP challenge digest".to_string()))?;
    let actual_hex = compute_otp_digest_hex(shop_id, target, otp_code, pepper)?;
    let actual = hex::decode(&actual_hex)
        .map_err(|_| EngineError::Permanent("Hex invariant failed".to_string()))?;
    if constant_time_eq(&actual, &expected) {
        Ok(())
    } else {
        Err(EngineError::Unauthorized("Invalid OTP code".to_string()))
    }
}

/// RFC 3174 SHA-1 digest (strictly for RFC 6238 TOTP) powered by RustCrypto `sha1`.
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}

pub fn hmac_sha1_raw(key: &[u8], msg: &[u8]) -> [u8; 20] {
    if let Ok(mut mac) = HmacSha1::new_from_slice(key) {
        mac.update(msg);
        return mac.finalize().into_bytes().into();
    }
    [0_u8; 20]
}

pub fn base32_encode(data: &[u8]) -> String {
    BASE32_NOPAD.encode(data)
}

pub fn base32_decode(encoded: &str) -> Result<Vec<u8>, EngineError> {
    let normalized: String = encoded
        .trim()
        .bytes()
        .filter(|&b| !matches!(b, b'=' | b' ' | b'-'))
        .map(|b| char::from(b.to_ascii_uppercase()))
        .collect();
    if normalized.is_empty() {
        return Ok(Vec::new());
    }
    BASE32_NOPAD
        .decode(normalized.as_bytes())
        .map_err(|_| EngineError::Validation {
            code: "INVALID_BASE32",
            message: "Invalid Base32 TOTP secret char".to_string(),
        })
}

pub fn totp_code_for_step(secret: &[u8], time_step: i64) -> String {
    let digest = hmac_sha1_raw(secret, &time_step.to_be_bytes());
    let offset = usize::from(digest.last().copied().unwrap_or(0) & 0x0f);
    let slice: [u8; 4] = digest
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .unwrap_or([0; 4]);
    let binary = u32::from_be_bytes(slice) & 0x7fff_ffff;
    format!("{:06}", binary % 1_000_000)
}

pub fn verify_totp_with_window(
    secret: &[u8],
    submitted_code: &str,
    unix_secs: i64,
    window_steps: u8,
    last_used_step: Option<i64>,
) -> Result<i64, EngineError> {
    let clean = submitted_code.trim();
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_TOTP_FORMAT",
            message: "TOTP must be 6 ASCII digits".to_string(),
        });
    }
    let current_step = unix_secs.div_euclid(30);
    let span = i64::from(window_steps.min(3));
    for delta in -span..=span {
        let step = current_step + delta;
        let expected = totp_code_for_step(secret, step);
        if constant_time_eq(clean.as_bytes(), expected.as_bytes()) {
            if let Some(last) = last_used_step
                && step <= last
            {
                return Err(EngineError::Unauthorized("TOTP code already used".to_string()));
            }
            return Ok(step);
        }
    }
    Err(EngineError::Unauthorized("Invalid TOTP code".to_string()))
}

fn derive_subkey(master: &[u8], purpose: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut h = Sha256::new();
    h.update(purpose);
    h.update(master);
    Zeroizing::new(h.finalize().into())
}

fn keystream_v2(enc_key: &[u8; 32], nonce_hex: &str, len: usize) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(len));
    let mut counter: u32 = 0;
    while out.len() < len {
        let mut h = Sha256::new();
        h.update(b"storeos_stream_v2:");
        h.update(enc_key);
        h.update(b":");
        h.update(nonce_hex.as_bytes());
        h.update(b":");
        h.update(counter.to_be_bytes());
        out.extend_from_slice(&h.finalize());
        counter = counter.wrapping_add(1);
    }
    out.truncate(len);
    out
}

/// Seals a `SecretString` with domain-separated Enc + MAC keys (`v2:<nonce>:<cipher>:<tag>`).
pub fn seal_secret_v2(
    master_key: &SecretString,
    aad: &str,
    plaintext: &SecretString,
) -> Result<String, EngineError> {
    let key_bytes = master_key.expose_secret().as_bytes();
    if key_bytes.len() < 16 {
        return Err(EngineError::Permanent("Master sealing key < 16 bytes".to_string()));
    }
    let enc_key = derive_subkey(key_bytes, b"storeos_enc_v2:");
    let mac_key = derive_subkey(key_bytes, b"storeos_mac_v2:");
    let nonce_hex = random_hex(16)?;
    let plain = plaintext.expose_secret().as_bytes();
    let stream = keystream_v2(&enc_key, &nonce_hex, plain.len());
    let cipher: Vec<u8> = plain.iter().zip(stream.iter()).map(|(p, k)| p ^ k).collect();
    let cipher_hex = hex::encode(&cipher);
    let tag_input = format!("storeos_seal_v2:{aad}:{nonce_hex}:{cipher_hex}");
    let tag_hex = compute_hmac_sha256_hex(&*mac_key, tag_input.as_bytes())?;
    Ok(format!("v2:{nonce_hex}:{cipher_hex}:{tag_hex}"))
}

/// Unseals and authenticates a `v2:` envelope strictly back into a `SecretString` (no plaintext fallback).
pub fn unseal_secret_v2(
    master_key: &SecretString,
    aad: &str,
    sealed: &str,
) -> Result<SecretString, EngineError> {
    let key_bytes = master_key.expose_secret().as_bytes();
    if key_bytes.len() < 16 {
        return Err(EngineError::Permanent("Master unseal key < 16 bytes".to_string()));
    }
    let mut parts = sealed.trim().splitn(4, ':');
    let (Some("v2"), Some(nonce_hex), Some(cipher_hex), Some(tag_hex)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(EngineError::Unauthorized("Malformed v2 sealed secret".to_string()));
    };
    if nonce_hex.len() != 32 || !nonce_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(EngineError::Unauthorized("Malformed v2 sealed nonce".to_string()));
    }
    let enc_key = derive_subkey(key_bytes, b"storeos_enc_v2:");
    let mac_key = derive_subkey(key_bytes, b"storeos_mac_v2:");
    let tag_input = format!("storeos_seal_v2:{aad}:{nonce_hex}:{cipher_hex}");
    verify_hmac_sha256_hex(&*mac_key, tag_input.as_bytes(), tag_hex)?;
    let cipher = hex::decode(cipher_hex)
        .map_err(|_| EngineError::Unauthorized("Malformed sealed ciphertext hex".to_string()))?;
    let stream = keystream_v2(&enc_key, nonce_hex, cipher.len());
    let plain: Zeroizing<Vec<u8>> =
        Zeroizing::new(cipher.iter().zip(stream.iter()).map(|(c, k)| c ^ k).collect());
    let utf8 = String::from_utf8(plain.to_vec())
        .map_err(|_| EngineError::Unauthorized("Sealed secret is not valid UTF-8".to_string()))?;
    Ok(SecretString::new(utf8))
}

/// Unseals a v2 cipher-text by trying primary and rotated fallback KEKs in order.
pub fn unseal_secret_with_fallback(
    keys: &[&SecretString],
    aad: &str,
    sealed: &str,
) -> Result<SecretString, EngineError> {
    if keys.is_empty() {
        return Err(EngineError::Unauthorized(
            "No decryption keys available for unsealing secret".to_string(),
        ));
    }
    let mut last_err: Option<EngineError> = None;
    for key in keys {
        match unseal_secret_v2(key, aad, sealed) {
            Ok(plain) => return Ok(plain),
            Err(err) => {
                // Reject structural tampering/misconfiguration immediately instead of probing fallback keys.
                if matches!(err, EngineError::Validation { .. } | EngineError::Permanent(_)) {
                    return Err(err);
                }
                last_err = Some(err);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        EngineError::Unauthorized("Sealed secret failed verification across all keys".to_string())
    }))
}

pub fn extract_basic_secret_api_key(auth_header: &str) -> Option<SecretString> {
    let (scheme, token) = auth_header.trim().split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let tok = token.trim();
    if tok.is_empty() {
        return None;
    }
    let decoded = if tok.starts_with("sk_") {
        tok.to_string()
    } else {
        String::from_utf8(decode_base64_standard(tok).ok()?).ok()?
    };
    let clean = decoded.split_once(':').map_or(decoded.as_str(), |(u, _)| u).trim();
    if clean.starts_with("sk_") {
        Some(SecretString::new(clean.to_string()))
    } else {
        None
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn password_otp_totp_and_sealed_secret_v2_roundtrip() {
        let pw = SecretString::new("StoreOS@V2Secure");
        let hashed = hash_password(&pw).expect("hash pw");
        assert!(verify_password_stretched(&pw, &hashed).is_ok());
        assert!(verify_password_stretched(&SecretString::new("wrong"), &hashed).is_err());

        let otp = generate_6digit_otp().expect("otp");
        let pepper = SecretString::new("otp-pepper-secret");
        let shop = ShopId::new();
        let digest = compute_otp_digest_hex(&shop, "+919876543210", &otp, &pepper).expect("otp hash");
        assert!(verify_otp_digest_hex(&shop, "+919876543210", &otp, &pepper, &digest).is_ok());

        // RFC 6238 test vector (t = 59 -> step 1 -> 287082)
        let totp_secret = b"12345678901234567890";
        assert_eq!(base32_decode(&base32_encode(totp_secret)).expect("b32"), totp_secret);
        assert_eq!(totp_code_for_step(totp_secret, 1), "287082");
        assert_eq!(verify_totp_with_window(totp_secret, "287082", 59, 1, None).expect("totp"), 1);

        let master = SecretString::new("0123456789abcdef0123456789abcdef");
        let raw_api_key = SecretString::new("rzp_live_secret_xyz");
        let sealed = seal_secret_v2(&master, "shop_1:razorpay", &raw_api_key).expect("seal v2");
        assert!(sealed.starts_with("v2:"));
        assert_eq!(unseal_secret_v2(&master, "shop_1:razorpay", &sealed).expect("unseal"), raw_api_key);
        assert!(unseal_secret_v2(&master, "shop_2:razorpay", &sealed).is_err());

        let old_master = SecretString::new("fedcba9876543210fedcba9876543210");
        let rotated_new = SecretString::new("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let wrong_short = SecretString::new("short");
        let sealed_old = seal_secret_v2(&old_master, "shop_1:razorpay", &raw_api_key).expect("seal old");
        assert_eq!(
            unseal_secret_with_fallback(&[&rotated_new, &old_master], "shop_1:razorpay", &sealed_old)
                .expect("fallback unseal"),
            raw_api_key
        );
        assert!(unseal_secret_with_fallback(&[], "shop_1:razorpay", &sealed_old).is_err());
        assert!(unseal_secret_with_fallback(&[&wrong_short], "shop_1:razorpay", &sealed_old).is_err());
    }

    #[test]
    fn argon2id_edge_standard_and_strong_password_policy_work() {
        let strong = SecretString::new("StoreOS@2026Strong");
        validate_strong_password(&strong, MIN_STRONG_PASSWORD_LEN, MAX_STRONG_PASSWORD_LEN, true)
            .expect("strong password ok");

        assert!(matches!(
            validate_strong_password(&SecretString::new("Short@1a"), 12, 70, true),
            Err(EngineError::Validation { code: "WEAK_PASSWORD_LENGTH", .. })
        ));
        assert!(matches!(
            validate_strong_password(&SecretString::new("StoreOS 2026!"), 12, 70, true),
            Err(EngineError::Validation { code: "INVALID_PASSWORD_WHITESPACE", .. })
        ));
        assert!(matches!(
            validate_strong_password(&SecretString::new("storeos2026strong"), 12, 70, true),
            Err(EngineError::Validation { code: "WEAK_PASSWORD_COMPLEXITY", .. })
        ));
        assert!(matches!(
            validate_strong_password(&SecretString::new("A1!a".repeat(20)), 12, 70, true),
            Err(EngineError::Validation { code: "WEAK_PASSWORD_LENGTH", .. })
        ));

        let edge_hash =
            hash_password_with_profile(&strong, PasswordKdfProfile::Argon2idEdge).expect("edge hash");
        assert!(edge_hash.starts_with("$argon2id$v=19$m=4096,t=1,p=1$"));
        assert!(verify_password_stretched(&strong, &edge_hash).is_ok());
        assert!(verify_password_stretched(&SecretString::new("WrongPass12!@"), &edge_hash).is_err());

        let std_hash = hash_password_with_profile(&strong, PasswordKdfProfile::Argon2idStandard)
            .expect("std hash");
        assert!(std_hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(verify_password_stretched(&strong, &std_hash).is_ok());
    }
}
