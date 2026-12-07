//! Secret redaction (`ZeroizeOnDrop`), constant-time equality, and Zero-PCI / Zero-Bank guards.
//!
//! StoreOS delegates all payment card/UPI/bank collection strictly to BYO gateways; raw card
//! numbers, CVV, expiry, and bank account/IFSC fields are structurally blocked at the edge.

use super::EngineError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::fmt;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const MAX_PCI_JSON_DEPTH: usize = 16;

const FORBIDDEN_PCI_BANK_KEYS: &[&str] = &[
    "aba",
    "accountholder",
    "accountno",
    "accountnumber",
    "acctno",
    "acctnum",
    "atmpin",
    "bankacct",
    "bankaccount",
    "bankaccountnumber",
    "bankdetails",
    "beneficiaryaccount",
    "bic",
    "bsb",
    "cardexpiry",
    "cardholdername",
    "cardno",
    "cardnum",
    "cardnumber",
    "cardpan",
    "ccnumber",
    "ccv",
    "creditcard",
    "creditcardnumber",
    "creditlimit",
    "csc",
    "cvc",
    "cvn",
    "cvv",
    "cvv2",
    "debitcard",
    "debitcardnumber",
    "expdate",
    "expmonth",
    "expyear",
    "expirydate",
    "iban",
    "ifsc",
    "ifsccode",
    "micr",
    "mpin",
    "pan",
    "pinblock",
    "routingno",
    "routingnumber",
    "securitycode",
    "sortcode",
    "swiftcode",
    "track1",
    "track2",
    "trackdata",
    "upipin",
    "validfrom",
    "validthru",
];

/// Zeroized secret string whose `Debug`, `Display`, and default `Serialize` always redact.
#[derive(Clone)]
pub struct SecretString(Zeroizing<String>);

impl SecretString {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(Zeroizing::new(raw.into()))
    }

    pub fn try_non_empty(raw: &str) -> Result<Self, EngineError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_SECRET",
                message: "Secret value cannot be empty".to_string(),
            });
        }
        Ok(Self::new(trimmed.to_string()))
    }

    /// Exposes the inner secret strictly at verified cryptographic/SDK boundaries.
    pub fn expose_secret(&self) -> &str {
        self.0.as_str()
    }
}

impl PartialEq for SecretString {
    fn eq(&self, other: &Self) -> bool {
        let a = self.0.as_bytes();
        let b = other.0.as_bytes();
        a.len() == b.len() && bool::from(a.ct_eq(b))
    }
}

impl Eq for SecretString {}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\"[REDACTED]\"")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Serialize for SecretString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("[REDACTED]")
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::new(raw))
    }
}

/// Generic redacted wrapper preventing accidental PII/OTP printing via `Debug` or `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Redacted<T> {
    inner: T,
}

impl<T> Redacted<T> {
    pub fn new(inner: T) -> Self {
        Self { inner }
    }

    pub fn expose(&self) -> &T {
        &self.inner
    }

    pub fn into_inner(self) -> T {
        self.inner
    }
}

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Redacted([REDACTED])")
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Rejects field keys associated with raw payment cards, CVVs, or bank accounts.
pub fn reject_raw_card_or_bank_key(key: &str) -> Result<(), EngineError> {
    let normalized: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();

    if FORBIDDEN_PCI_BANK_KEYS.contains(&normalized.as_str()) {
        return Err(EngineError::Validation {
            code: "PCI_BANK_FORBIDDEN",
            message: "Raw card or bank fields are forbidden; collect payments only via hosted gateway sessions".to_string(),
        });
    }
    Ok(())
}

/// Detects 13-19 digit sequences passing Luhn checksum (PAN guard; ignores 10-digit phones & 12-digit UTRs).
pub fn looks_like_raw_payment_card_number(raw: &str) -> bool {
    let mut digits = [0_u8; 19];
    let mut len = 0_usize;

    for b in raw.bytes() {
        if b == b' ' || b == b'-' {
            continue;
        }
        if !b.is_ascii_digit() {
            return false;
        }
        let Some(slot) = digits.get_mut(len) else {
            return false;
        };
        *slot = b - b'0';
        len += 1;
    }

    if !(13..=19).contains(&len) {
        return false;
    }
    let Some(slice) = digits.get(..len) else {
        return false;
    };

    let sum: u32 = slice
        .iter()
        .rev()
        .enumerate()
        .map(|(idx, &d)| {
            if idx % 2 == 1 {
                let doubled = d * 2;
                u32::from(if doubled > 9 { doubled - 9 } else { doubled })
            } else {
                u32::from(d)
            }
        })
        .sum();

    sum > 0 && sum.is_multiple_of(10)
}

/// Scans free-text strings for embedded 13..=19 digit Luhn card numbers bounded at non-alphanumeric edges.
pub fn contains_embedded_luhn_card_number(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut i = 0_usize;
    while i < bytes.len() {
        let cur = bytes.get(i).copied().unwrap_or(0);
        let prev_is_alnum = i
            .checked_sub(1)
            .and_then(|p| bytes.get(p).copied())
            .is_some_and(|b| b.is_ascii_alphanumeric());
        if cur.is_ascii_digit() && !prev_is_alnum {
            let start = i;
            let mut end = i;
            while let Some(&b) = bytes.get(end) {
                if b.is_ascii_digit() || b == b' ' || b == b'-' {
                    end += 1;
                } else {
                    break;
                }
            }
            let next_is_alnum = bytes
                .get(end)
                .copied()
                .is_some_and(|b| b.is_ascii_alphanumeric());
            if !next_is_alnum
                && let Some(candidate) = raw.get(start..end)
                && has_embedded_luhn_window(candidate)
            {
                return true;
            }
            i = end.saturating_add(1);
        } else {
            i += 1;
        }
    }
    false
}

/// Checks full span and whitespace/hyphen sub-windows inside a numeric run so trailing metadata
/// (e.g., `"4111 1111 1111 1111 12/26"`) cannot dilute a 13..=19 digit PAN beyond length 19.
fn has_embedded_luhn_window(span: &str) -> bool {
    if looks_like_raw_payment_card_number(span) {
        return true;
    }
    let bytes = span.as_bytes();
    for idx in (0..=bytes.len()).rev() {
        let at_boundary = idx < bytes.len() && matches!(bytes.get(idx), Some(b' ' | b'-'));
        if at_boundary
            && let Some(sub) = span.get(..idx)
            && looks_like_raw_payment_card_number(sub)
        {
            return true;
        }
    }
    false
}

/// Recursively verifies an untrusted JSON payload contains no raw card numbers or bank fields.
pub fn reject_pci_or_bank_json(value: &Value) -> Result<(), EngineError> {
    scan_json_depth(value, 0)
}

fn scan_json_depth(value: &Value, depth: usize) -> Result<(), EngineError> {
    if depth > MAX_PCI_JSON_DEPTH {
        return Err(EngineError::Validation {
            code: "PAYLOAD_TOO_DEEP",
            message: "JSON nesting exceeds maximum allowed depth".to_string(),
        });
    }

    match value {
        Value::String(s) => {
            if looks_like_raw_payment_card_number(s) || contains_embedded_luhn_card_number(s) {
                return Err(EngineError::Validation {
                    code: "PCI_BANK_FORBIDDEN",
                    message: "Raw payment card numbers are forbidden; use gateway hosted checkout".to_string(),
                });
            }
            Ok(())
        }
        Value::Number(n) => {
            if let Some(u) = n.as_u64()
                && u >= 2_000_000_000_000
                && looks_like_raw_payment_card_number(&u.to_string())
            {
                return Err(EngineError::Validation {
                    code: "PCI_BANK_FORBIDDEN",
                    message: "Raw numeric card PANs are forbidden; use gateway hosted checkout".to_string(),
                });
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                scan_json_depth(item, depth + 1)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map {
                reject_raw_card_or_bank_key(k)?;
                scan_json_depth(v, depth + 1)?;
            }
            Ok(())
        }
        Value::Null | Value::Bool(_) => Ok(()),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secret_string_redacts_every_surface_and_compares_ct() {
        let s = SecretString::try_non_empty("whsec_live_12345").expect("non-empty secret");
        assert_eq!(format!("{s}"), "[REDACTED]");
        assert_eq!(format!("{s:?}"), "\"[REDACTED]\"");
        assert_eq!(serde_json::to_string(&s).expect("serialize"), "\"[REDACTED]\"");
        assert_eq!(s.expose_secret(), "whsec_live_12345");
        assert_eq!(s, SecretString::new("whsec_live_12345"));
        assert_ne!(s, SecretString::new("whsec_live_99999"));
    }

    #[test]
    fn pci_and_bank_guard_rejects_cards_but_allows_phones_utrs_and_gstin() {
        let bad_key = json!({ "payment": { "bank_account_number": "0011223344" } });
        assert!(matches!(
            reject_pci_or_bank_json(&bad_key),
            Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
        ));

        let luhn_test_card = ["4111", "1111", "1111", "1111"].join(" ");
        let bad_pan = json!({ "metadata": { "note": luhn_test_card } });
        assert!(matches!(
            reject_pci_or_bank_json(&bad_pan),
            Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
        ));

        let embedded_card = json!({ "comment": format!("Customer note {}", ["4111", "1111", "1111", "1111"].join("-")) });
        assert!(matches!(
            reject_pci_or_bank_json(&embedded_card),
            Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
        ));

        let bad_credit = json!({ "credit_card_number": "tok_123" });
        assert!(matches!(
            reject_pci_or_bank_json(&bad_credit),
            Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
        ));

        let bad_num_pan = json!({ "ref_no": 4111111111111111_u64 });
        assert!(matches!(
            reject_pci_or_bank_json(&bad_num_pan),
            Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
        ));

        let bad_split_pan = json!({ "memo": format!("{} 12/26", ["4111", "1111", "1111", "1111"].join(" ")) });
        assert!(matches!(
            reject_pci_or_bank_json(&bad_split_pan),
            Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
        ));

        let clean_commerce = json!({
            "phone": "9876543210",
            "utr_ref": "412345678901",
            "created_at_ms": 1_760_000_000_000_u64,
            "gstin": "27AABCU9603R1ZM",
            "gateway_session_id": "sess_rzp_01J"
        });
        assert!(reject_pci_or_bank_json(&clean_commerce).is_ok());
    }
}
