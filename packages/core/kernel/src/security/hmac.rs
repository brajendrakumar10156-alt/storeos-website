//! Constant-time digests, Base64, replay-checked webhook HMAC (Razorpay, Cashfree,
//! Stripe, PhonePe, Adyen, and payment aggregators). Zero slice indexing.

use crate::types::EngineError;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;
type HmacSha512 = Hmac<Sha512>;

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

pub fn verify_sha256_token_hex(raw_token: &str, stored_sha256_hex: &str) -> Result<(), EngineError> {
    let expected = hex::decode(stored_sha256_hex.trim())
        .map_err(|_| EngineError::Unauthorized("Malformed stored token hash".into()))?;
    let mut hasher = Sha256::new();
    hasher.update(raw_token.trim().as_bytes());
    let actual = hasher.finalize();
    if constant_time_eq(&actual, &expected) {
        Ok(())
    } else {
        Err(EngineError::Unauthorized("Invalid API token".into()))
    }
}

pub fn compute_hmac_sha256_bytes(secret: &[u8], payload: &[u8]) -> Result<[u8; 32], EngineError> {
    if secret.is_empty() {
        return Err(EngineError::Unauthorized("Empty HMAC signing key".into()));
    }
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|_| EngineError::Unauthorized("Invalid HMAC key".into()))?;
    mac.update(payload);
    Ok(mac.finalize().into_bytes().into())
}

pub fn compute_hmac_sha256_hex(secret: &[u8], payload: &[u8]) -> Result<String, EngineError> {
    Ok(hex::encode(compute_hmac_sha256_bytes(secret, payload)?))
}

pub fn compute_hmac_sha512_hex(secret: &[u8], payload: &[u8]) -> Result<String, EngineError> {
    if secret.is_empty() {
        return Err(EngineError::Unauthorized("Empty HMAC-SHA512 secret".into()));
    }
    let mut mac = HmacSha512::new_from_slice(secret)
        .map_err(|_| EngineError::Unauthorized("Invalid HMAC-SHA512 key".into()))?;
    mac.update(payload);
    Ok(hex::encode(mac.finalize().into_bytes()))
}

fn verify_hmac_sha256_raw(secret: &[u8], payload: &[u8], expected: &[u8]) -> Result<(), EngineError> {
    if secret.is_empty() {
        return Err(EngineError::Unauthorized("Empty webhook secret".into()));
    }
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|_| EngineError::Unauthorized("Invalid HMAC key".into()))?;
    mac.update(payload);
    let actual = mac.finalize().into_bytes();
    if constant_time_eq(&actual, expected) {
        Ok(())
    } else {
        Err(EngineError::Unauthorized("Invalid webhook signature".into()))
    }
}

pub fn verify_hmac_sha256_hex(secret: &[u8], payload: &[u8], hex_sig: &str) -> Result<(), EngineError> {
    let expected = hex::decode(hex_sig.trim())
        .map_err(|_| EngineError::Unauthorized("Malformed webhook signature hex".into()))?;
    verify_hmac_sha256_raw(secret, payload, &expected)
}

pub fn verify_hmac_sha256_base64(secret: &[u8], payload: &[u8], b64_sig: &str) -> Result<(), EngineError> {
    let expected = decode_base64_standard(b64_sig.trim())?;
    verify_hmac_sha256_raw(secret, payload, &expected)
}

pub fn verify_hmac_sha512_hex(secret: &[u8], payload: &[u8], hex_sig: &str) -> Result<(), EngineError> {
    if secret.is_empty() {
        return Err(EngineError::Unauthorized("Empty HMAC-SHA512 secret".into()));
    }
    let expected = hex::decode(hex_sig.trim())
        .map_err(|_| EngineError::Unauthorized("Malformed HMAC-SHA512 hex".into()))?;
    let mut mac = HmacSha512::new_from_slice(secret)
        .map_err(|_| EngineError::Unauthorized("Invalid HMAC-SHA512 key".into()))?;
    mac.update(payload);
    if constant_time_eq(&mac.finalize().into_bytes(), &expected) {
        Ok(())
    } else {
        Err(EngineError::Unauthorized("Invalid HMAC-SHA512 signature".into()))
    }
}

pub fn verify_webhook_with_replay_window(
    secret: &[u8],
    payload: &[u8],
    hex_signature: &str,
    event_ts_secs: i64,
    now_secs: i64,
    max_skew_secs: i64,
) -> Result<(), EngineError> {
    verify_hmac_sha256_hex(secret, payload, hex_signature)?;
    let Ok(max_skew) = u64::try_from(max_skew_secs) else {
        return Err(EngineError::Unauthorized("Negative replay window".into()));
    };
    let skew = now_secs.abs_diff(event_ts_secs);
    if skew > max_skew {
        return Err(EngineError::Unauthorized(format!(
            "Webhook timestamp outside replay window ({skew}s > {max_skew}s)"
        )));
    }
    Ok(())
}

pub fn verify_stripe_webhook_signature(
    secret: &[u8],
    raw_body: &[u8],
    stripe_sig_header: &str,
    now_secs: i64,
    max_skew_secs: i64,
) -> Result<(String, i64), EngineError> {
    if secret.is_empty() {
        return Err(EngineError::Unauthorized("Empty Stripe webhook secret".into()));
    }
    let mut event_ts: Option<i64> = None;
    let mut v1_sigs: Vec<&str> = Vec::new();
    for part in stripe_sig_header.split(',') {
        if let Some((k, v)) = part.trim().split_once('=') {
            match k.trim() {
                "t" => {
                    if let Ok(ts) = v.trim().parse::<i64>() {
                        if let Some(prev_ts) = event_ts
                            && prev_ts != ts
                        {
                            return Err(EngineError::Unauthorized(
                                "Conflicting Stripe 't' timestamps in signature header".into(),
                            ));
                        }
                        event_ts = Some(ts);
                    }
                }
                "v1" => {
                    let s = v.trim();
                    if !s.is_empty() {
                        v1_sigs.push(s);
                    }
                }
                _ => {}
            }
        }
    }
    let ts = event_ts.ok_or_else(|| EngineError::Unauthorized("Missing Stripe 't' timestamp".into()))?;
    if v1_sigs.is_empty() {
        return Err(EngineError::Unauthorized("Missing Stripe 'v1' signature".into()));
    }
    let Ok(max_skew) = u64::try_from(max_skew_secs) else {
        return Err(EngineError::Unauthorized("Negative replay window".into()));
    };
    if now_secs.abs_diff(ts) > max_skew {
        return Err(EngineError::Unauthorized("Stripe webhook outside replay window".into()));
    }
    let mut signed = Vec::with_capacity(24 + raw_body.len());
    signed.extend_from_slice(ts.to_string().as_bytes());
    signed.push(b'.');
    signed.extend_from_slice(raw_body);
    for v1 in v1_sigs {
        if verify_hmac_sha256_hex(secret, &signed, v1).is_ok() {
            return Ok((v1.to_string(), ts));
        }
    }
    Err(EngineError::Unauthorized("Invalid Stripe 'v1' signature".into()))
}

pub fn verify_phonepe_webhook_x_verify(
    salt_key: &str,
    salt_index: &str,
    base64_response: &str,
    x_verify_header: &str,
) -> Result<(), EngineError> {
    if salt_key.trim().is_empty() || base64_response.trim().is_empty() {
        return Err(EngineError::Unauthorized("Empty PhonePe salt or payload".into()));
    }
    let idx = if salt_index.trim().is_empty() { "1" } else { salt_index.trim() };
    let expected = format!(
        "{}###{idx}",
        sha256_hex(format!("{}{}", base64_response.trim(), salt_key.trim()).as_bytes())
    );
    if constant_time_eq(x_verify_header.trim().as_bytes(), expected.as_bytes()) {
        Ok(())
    } else {
        Err(EngineError::Unauthorized("Invalid PhonePe X-VERIFY".into()))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn verify_adyen_hmac_signature(
    hex_hmac_key: &str,
    psp_ref: &str,
    orig_ref: &str,
    merchant_account: &str,
    merchant_ref: &str,
    value_minor: i64,
    currency: &str,
    event_code: &str,
    success: &str,
    submitted_b64_sig: &str,
) -> Result<(), EngineError> {
    let key_bytes = hex::decode(hex_hmac_key.trim())
        .map_err(|_| EngineError::Unauthorized("Malformed Adyen hex HMAC key".into()))?;
    if key_bytes.is_empty() {
        return Err(EngineError::Unauthorized("Empty Adyen HMAC key".into()));
    }
    let esc = |s: &str| s.replace('\\', "\\\\").replace(':', "\\:");
    let signing_str = format!(
        "{}:{}:{}:{}:{value_minor}:{}:{}:{}",
        esc(psp_ref),
        esc(orig_ref),
        esc(merchant_account),
        esc(merchant_ref),
        esc(currency),
        esc(event_code),
        esc(success),
    );
    verify_hmac_sha256_base64(&key_bytes, signing_str.as_bytes(), submitted_b64_sig)
}

pub fn encode_base64_standard(input: &[u8]) -> String {
    STANDARD.encode(input)
}

pub fn decode_base64_standard(input: &str) -> Result<Vec<u8>, EngineError> {
    STANDARD
        .decode(input.trim())
        .map_err(|_| EngineError::Unauthorized("Malformed base64 payload".into()))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn webhook_signatures_stripe_phonepe_adyen_and_base64_roundtrip() {
        let b64 = encode_base64_standard(b"storeos-v2");
        assert_eq!(decode_base64_standard(&b64).expect("decode b64"), b"storeos-v2");

        let secret = b"whsec_test_stripe";
        let ts = 1_710_000_000_i64;
        let body = br#"{"id":"evt_1"}"#;
        let signed = format!("{ts}.{}", std::str::from_utf8(body).expect("utf8"));
        let v1 = compute_hmac_sha256_hex(secret, signed.as_bytes()).expect("hmac");
        let hdr = format!("t={ts},v0=deadbeef,v1={v1}");
        assert!(verify_stripe_webhook_signature(secret, body, &hdr, ts + 5, 300).is_ok());
        assert!(verify_stripe_webhook_signature(secret, body, &hdr, ts + 400, 300).is_err());
        let dup_hdr = format!("t=100,t={ts},v1={v1}");
        assert!(verify_stripe_webhook_signature(secret, body, &dup_hdr, ts + 5, 300).is_err());

        let pp_b64 = "eyJzdWNjZXNzIjp0cnVlfQ==";
        let pp_salt = "salt_01";
        let pp_xv = format!("{}###1", sha256_hex(format!("{pp_b64}{pp_salt}").as_bytes()));
        assert!(verify_phonepe_webhook_x_verify(pp_salt, "1", pp_b64, &pp_xv).is_ok());
        assert!(verify_phonepe_webhook_x_verify(pp_salt, "1", "tampered", &pp_xv).is_err());

        let adyen_hex_key = "44782DEF547AAA06C910C43932B1EB0C71FC68D9D0C057550C48EC2ACF6B056B";
        let key_raw = hex::decode(adyen_hex_key).expect("hex key");
        let signing_payload = "7914::TestMerchant:Ref1:1130:EUR:AUTHORISATION:true";
        let mut mac = HmacSha256::new_from_slice(&key_raw).expect("mac");
        mac.update(signing_payload.as_bytes());
        let sig_b64 = encode_base64_standard(&mac.finalize().into_bytes());
        assert!(verify_adyen_hmac_signature(
            adyen_hex_key, "7914", "", "TestMerchant", "Ref1", 1130, "EUR", "AUTHORISATION", "true", &sig_b64
        ).is_ok());
    }
}
