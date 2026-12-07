//! Unbiased Crockford-Base32 CSPRNG code generation, canonical normalization,
//! keyed HMAC indexing, Argon2id/PBKDF2 PIN KDF with dummy timing protection,
//! exponential lockout, `SecretString` sealing, and Apple/Google Wallet pass manifests.

use crate::errors::{invalid_card_or_pin_err, val_err};
use crate::inputs::GiftCardCryptoConfig;
use crate::models::{GiftCardDesignDto, GiftCardDto};
use crate::models_ops::{
    AppleWalletStoreCardManifest, GoogleWalletGenericPassManifest, WalletPassManifestDto,
};
use chrono::DateTime;
use std::sync::OnceLock;
use storeos_kernel::security::auth_tokens::{
    hash_password_with_profile, seal_secret_v2, unseal_secret_v2, verify_password_stretched,
    PasswordKdfProfile,
};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{EngineError, GiftCardId, SecretString, ShopId};
use zeroize::Zeroizing;

const CROCKFORD_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
static DUMMY_PIN_HASH_EDGE: OnceLock<String> = OnceLock::new();
static DUMMY_PIN_HASH_STD: OnceLock<String> = OnceLock::new();
static DUMMY_PIN_HASH_PBKDF2: OnceLock<String> = OnceLock::new();

pub fn validate_crypto_config(cfg: &GiftCardCryptoConfig) -> Result<(), EngineError> {
    if cfg.hmac_pepper.expose_secret().len() < 16 {
        return Err(val_err(
            "WEAK_GIFT_CARD_PEPPER",
            "GiftCard hmac_pepper must be at least 16 bytes",
        ));
    }
    if cfg.master_seal_key.expose_secret().len() < 16 {
        return Err(val_err(
            "WEAK_GIFT_CARD_SEAL_KEY",
            "GiftCard master_seal_key must be at least 16 bytes",
        ));
    }
    Ok(())
}

/// Unbiased CSPRNG Crockford-Base32 generator (`32 = 2^5`, bitwise `& 0x1F` gives 0 modulo bias).
pub fn generate_crockford_code(
    prefix: &str,
    segments: i64,
    segment_len: i64,
) -> Result<(String, String), EngineError> {
    let clean_prefix = normalize_prefix(prefix)?;
    if !(2..=6).contains(&segments) || !(3..=6).contains(&segment_len) {
        return Err(val_err(
            "INVALID_CODE_SHAPE",
            "Code segments must be 2..=6 and segment_len 3..=6",
        ));
    }
    let total_chars = usize::try_from(segments * segment_len)
        .map_err(|_| EngineError::MathOverflow)?;
    let mut rnd = Zeroizing::new(vec![0_u8; total_chars]);
    getrandom::getrandom(&mut rnd)
        .map_err(|e| EngineError::Permanent(format!("GiftCard CSPRNG failure: {e}")))?;

    let seg_len_u = usize::try_from(segment_len).map_err(|_| EngineError::MathOverflow)?;
    let mut display = String::with_capacity(clean_prefix.len() + 1 + total_chars + 6);
    if !clean_prefix.is_empty() {
        display.push_str(&clean_prefix);
        display.push('-');
    }
    for (idx, b) in rnd.iter().enumerate() {
        if idx > 0 && idx % seg_len_u == 0 {
            display.push('-');
        }
        let alpha_idx = usize::from(b & 0x1F);
        let ch = CROCKFORD_ALPHABET
            .get(alpha_idx)
            .copied()
            .unwrap_or(b'0');
        display.push(char::from(ch));
    }
    let canonical = normalize_code_for_hash(&display)?;
    Ok((display, canonical))
}

pub fn normalize_prefix(raw: &str) -> Result<String, EngineError> {
    let clean: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if clean.is_empty() || clean.len() > 8 {
        return Err(val_err(
            "INVALID_CODE_PREFIX",
            "GiftCard code prefix must be 1..=8 ASCII alphanumeric chars",
        ));
    }
    Ok(clean)
}

/// Canonical normalization strips separators/whitespace and maps Crockford I/L->1 and O->0.
pub fn normalize_code_for_hash(raw: &str) -> Result<String, EngineError> {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if ch == '-' || ch.is_ascii_whitespace() {
            continue;
        }
        if !ch.is_ascii_alphanumeric() {
            return Err(invalid_card_or_pin_err());
        }
        let mapped = match ch.to_ascii_uppercase() {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        };
        out.push(mapped);
    }
    if !(8..=48).contains(&out.len()) {
        return Err(invalid_card_or_pin_err());
    }
    Ok(out)
}

pub fn normalize_email_for_hmac(raw: &SecretString) -> Result<String, EngineError> {
    let clean = raw.expose_secret().trim().to_ascii_lowercase();
    if !clean.contains('@') || clean.len() < 3 || clean.len() > 254 {
        return Err(val_err("INVALID_EMAIL", "Assigned email is invalid"));
    }
    Ok(clean)
}

pub fn compute_code_hmac(
    cfg: &GiftCardCryptoConfig,
    shop_id: &ShopId,
    canonical_code: &str,
) -> Result<String, EngineError> {
    validate_crypto_config(cfg)?;
    let msg = format!("storeos_gc_code_v1:{shop_id}:{canonical_code}");
    compute_hmac_sha256_hex(cfg.hmac_pepper.expose_secret().as_bytes(), msg.as_bytes())
}

pub fn compute_email_hmac(
    cfg: &GiftCardCryptoConfig,
    shop_id: &ShopId,
    normalized_email: &str,
) -> Result<String, EngineError> {
    validate_crypto_config(cfg)?;
    let msg = format!("storeos_gc_email_v1:{shop_id}:{normalized_email}");
    compute_hmac_sha256_hex(cfg.hmac_pepper.expose_secret().as_bytes(), msg.as_bytes())
}

pub fn extract_last4(canonical: &str) -> String {
    let len = canonical.len();
    let start = len.saturating_sub(4);
    canonical.get(start..).unwrap_or(canonical).to_string()
}

pub fn validate_pin_format(pin: &SecretString) -> Result<String, EngineError> {
    let clean = pin.expose_secret().trim();
    if !(4..=16).contains(&clean.len()) || !clean.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(val_err(
            "INVALID_PIN_FORMAT",
            "GiftCard PIN must be 4..=16 ASCII alphanumeric characters",
        ));
    }
    Ok(clean.to_string())
}

pub fn hash_pin_phc(
    profile: PasswordKdfProfile,
    shop_id: &ShopId,
    card_id: &GiftCardId,
    pin: &SecretString,
) -> Result<String, EngineError> {
    let clean = validate_pin_format(pin)?;
    let domain_bound = SecretString::new(format!("storeos_gc_pin_v1:{shop_id}:{card_id}:{clean}"));
    hash_password_with_profile(&domain_bound, profile)
}

pub fn run_dummy_pin_verify(profile: PasswordKdfProfile) {
    let slot = match profile {
        PasswordKdfProfile::Argon2idEdge => &DUMMY_PIN_HASH_EDGE,
        PasswordKdfProfile::Argon2idStandard => &DUMMY_PIN_HASH_STD,
        PasswordKdfProfile::Pbkdf2Sha256 => &DUMMY_PIN_HASH_PBKDF2,
    };
    let dummy_hash = slot.get_or_init(|| {
        let dummy = SecretString::new("storeos_gc_pin_v1:dummy_shop:dummy_card:000000".to_string());
        hash_password_with_profile(&dummy, profile).unwrap_or_default()
    });
    if !dummy_hash.is_empty() {
        let probe = SecretString::new("storeos_gc_pin_v1:dummy_shop:dummy_card:999999".to_string());
        let _ = verify_password_stretched(&probe, dummy_hash);
    }
}

pub fn verify_card_pin(
    profile: PasswordKdfProfile,
    shop_id: &ShopId,
    card_id: &GiftCardId,
    stored_phc: Option<&str>,
    is_pin_required: bool,
    submitted_pin: Option<&SecretString>,
) -> Result<bool, EngineError> {
    match stored_phc {
        None => {
            run_dummy_pin_verify(profile);
            if is_pin_required {
                return Ok(false);
            }
            Ok(true)
        }
        Some(phc) => {
            let Some(pin) = submitted_pin else {
                run_dummy_pin_verify(profile);
                return Ok(false);
            };
            let clean = pin.expose_secret().trim();
            if clean.is_empty() || clean.len() > 32 {
                run_dummy_pin_verify(profile);
                return Ok(false);
            }
            let domain_bound =
                SecretString::new(format!("storeos_gc_pin_v1:{shop_id}:{card_id}:{clean}"));
            Ok(verify_password_stretched(&domain_bound, phc).is_ok())
        }
    }
}

pub fn calculate_lockout_until_ms(
    next_failed_attempts: i64,
    max_attempts: i64,
    base_lockout_ms: i64,
    now_ms: i64,
) -> Option<i64> {
    if next_failed_attempts < max_attempts.max(1) {
        return None;
    }
    let exp = u32::try_from((next_failed_attempts - max_attempts.max(1)).min(6)).unwrap_or(6);
    let dur = base_lockout_ms
        .max(1_000)
        .saturating_mul(1_i64 << exp)
        .min(86_400_000);
    Some(now_ms.saturating_add(dur))
}

pub fn seal_contact(
    cfg: &GiftCardCryptoConfig,
    shop_id: &ShopId,
    card_id: &GiftCardId,
    contact: &SecretString,
) -> Result<String, EngineError> {
    validate_crypto_config(cfg)?;
    let aad = format!("gc_contact:{shop_id}:{card_id}");
    seal_secret_v2(&cfg.master_seal_key, &aad, contact)
}

pub fn unseal_contact(
    cfg: &GiftCardCryptoConfig,
    shop_id: &ShopId,
    card_id: &GiftCardId,
    sealed: &str,
) -> Result<SecretString, EngineError> {
    validate_crypto_config(cfg)?;
    let aad = format!("gc_contact:{shop_id}:{card_id}");
    unseal_secret_v2(&cfg.master_seal_key, &aad, sealed)
}

pub fn seal_scheduled_code(
    cfg: &GiftCardCryptoConfig,
    shop_id: &ShopId,
    card_id: &GiftCardId,
    plain_code: &SecretString,
) -> Result<String, EngineError> {
    validate_crypto_config(cfg)?;
    let aad = format!("gc_sched_code:{shop_id}:{card_id}");
    seal_secret_v2(&cfg.master_seal_key, &aad, plain_code)
}

pub fn unseal_scheduled_code(
    cfg: &GiftCardCryptoConfig,
    shop_id: &ShopId,
    card_id: &GiftCardId,
    sealed: &str,
) -> Result<SecretString, EngineError> {
    validate_crypto_config(cfg)?;
    let aad = format!("gc_sched_code:{shop_id}:{card_id}");
    unseal_secret_v2(&cfg.master_seal_key, &aad, sealed)
}

/// Builds Apple Wallet PKPass (`storeCard`) + Google Wallet (`GenericObject`) compatible manifest JSON.
/// Uses masked last4 + opaque card serial — never leaks raw redeemable code on locked cards.
pub fn build_wallet_pass_manifest(
    card: &GiftCardDto,
    design: Option<&GiftCardDesignDto>,
    shop_display_name: &str,
) -> WalletPassManifestDto {
    let bg = design.map_or("#111827", |d| d.background_color.as_str()).to_string();
    let fg = design.map_or("#FFFFFF", |d| d.text_color.as_str()).to_string();
    let accent = design.map_or("#F59E0B", |d| d.accent_color.as_str()).to_string();
    let masked = format!("{}-****-{}", card.code_prefix, card.last4);
    let exp_iso = card
        .expires_at_ms
        .and_then(DateTime::from_timestamp_millis)
        .map(|dt| dt.to_rfc3339());
    let micros = i128::from(card.available_amount_minor) * 10_000;

    WalletPassManifestDto {
        shop_id: card.shop_id.clone(),
        gift_card_id: card.id.clone(),
        apple_pkpass: AppleWalletStoreCardManifest {
            format_version: 1,
            serial_number: card.id.to_string(),
            description: format!("{shop_display_name} Gift Card"),
            organization_name: shop_display_name.to_string(),
            background_color: bg.clone(),
            foreground_color: fg,
            label_color: accent,
            logo_text: shop_display_name.to_string(),
            masked_code: masked.clone(),
            balance_minor: card.available_amount_minor,
            currency_code: card.currency_code.as_str().to_string(),
            pin_required_notice: card.is_pin_required,
            expiration_date_iso: exp_iso,
            barcode_format: "PKBarcodeFormatQR".to_string(),
            barcode_message_masked_or_token: format!("storeos://gc/{}/{}", card.shop_id, card.id),
        },
        google_wallet: GoogleWalletGenericPassManifest {
            class_id: format!("storeos.{}.giftcard", card.shop_id),
            object_id: format!("storeos.{}.{}", card.shop_id, card.id),
            state: format!("{:?}", card.status).to_ascii_uppercase(),
            card_title: format!("{shop_display_name} Gift Card"),
            header: masked.clone(),
            hex_background_color: bg,
            balance_micros_str: micros.to_string(),
            currency_code: card.currency_code.as_str().to_string(),
            barcode_alternate_text: masked,
        },
    }
}
