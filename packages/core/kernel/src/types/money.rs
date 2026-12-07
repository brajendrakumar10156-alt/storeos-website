//! Exact minor-unit integer money math (`Paise`), ISO-4217 `CurrencyCode`,
//! Cross-currency arithmetic `Money` guards, and Cloudflare D1 `2^53 - 1` bounds.

use super::EngineError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Cloudflare D1 binds integers via JS safe Number (`2^53 - 1`).
pub const D1_MAX_SAFE_INT: i64 = 9_007_199_254_740_991;

/// Monetary amount in integer minor units (`₹1.00 = 100 paise`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Paise(pub i64);

impl Paise {
    pub const ZERO: Self = Self(0);

    pub fn from_non_negative(amount: i64) -> Result<Self, EngineError> {
        if amount < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_AMOUNT",
                message: "Monetary amount cannot be negative".to_string(),
            });
        }
        Self(amount).validate_d1_safe()
    }

    pub fn validate_d1_safe(self) -> Result<Self, EngineError> {
        if !(-D1_MAX_SAFE_INT..=D1_MAX_SAFE_INT).contains(&self.0) {
            return Err(EngineError::MathOverflow);
        }
        Ok(self)
    }

    pub fn as_d1_safe_i64(self) -> Result<i64, EngineError> {
        self.validate_d1_safe().map(|p| p.0)
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self, EngineError> {
        self.0
            .checked_add(rhs.0)
            .map(Self)
            .ok_or(EngineError::MathOverflow)?
            .validate_d1_safe()
    }

    pub fn checked_sub(self, rhs: Self) -> Result<Self, EngineError> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or(EngineError::MathOverflow)?
            .validate_d1_safe()
    }

    /// Multiplies unit price by strictly positive line quantity (`qty >= 1`).
    pub fn checked_mul_qty(self, qty: u32) -> Result<Self, EngineError> {
        if qty == 0 {
            return Err(EngineError::Validation {
                code: "INVALID_QTY",
                message: "Line item quantity must be at least 1".to_string(),
            });
        }
        self.0
            .checked_mul(i64::from(qty))
            .map(Self)
            .ok_or(EngineError::MathOverflow)?
            .validate_d1_safe()
    }

    /// Computes basis-points fraction (`10_000 bps = 100%`) using deterministic `i128` half-up rounding.
    pub fn mul_bps_half_up(self, bps: u32) -> Result<Self, EngineError> {
        let wide = i128::from(self.0)
            .checked_mul(i128::from(bps))
            .ok_or(EngineError::MathOverflow)?;
        let rounded = if wide >= 0 {
            (wide + 5_000) / 10_000
        } else {
            (wide - 5_000) / 10_000
        };
        let as_i64 = i64::try_from(rounded).map_err(|_| EngineError::MathOverflow)?;
        Self(as_i64).validate_d1_safe()
    }

    /// Splits intrastate GST cleanly with `CGST == SGST` guaranteed (NIC e-Invoice compliance).
    /// Any odd 1-paisa remainder is isolated into `round_off` (`cgst + sgst + round_off == total_gst`).
    pub fn split_equal_cgst_sgst(total_gst: Self) -> Result<(Self, Self, Self), EngineError> {
        total_gst.validate_d1_safe()?;
        let each = Self(total_gst.0 / 2);
        let double = each.checked_add(each)?;
        let round_off = total_gst.checked_sub(double)?;
        Ok((each, each, round_off))
    }
}

/// Canonical 3-letter uppercase ISO-4217 currency code (`INR`, `USD`, etc.).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CurrencyCode([u8; 3]);

impl CurrencyCode {
    pub const INR: Self = Self(*b"INR");
    pub const BDT: Self = Self(*b"BDT");
    pub const NPR: Self = Self(*b"NPR");
    pub const PKR: Self = Self(*b"PKR");
    pub const LKR: Self = Self(*b"LKR");
    pub const USD: Self = Self(*b"USD");
    pub const EUR: Self = Self(*b"EUR");
    pub const GBP: Self = Self(*b"GBP");
    pub const AED: Self = Self(*b"AED");
    pub const SGD: Self = Self(*b"SGD");
    pub const JPY: Self = Self(*b"JPY");
    pub const KWD: Self = Self(*b"KWD");
    pub const IDR: Self = Self(*b"IDR");
    pub const CLF: Self = Self(*b"CLF");

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        let clean = raw.trim().to_ascii_uppercase();
        let bytes = clean.as_bytes();
        if bytes.len() != 3 || !bytes.iter().all(u8::is_ascii_alphabetic) {
            return Err(EngineError::Validation {
                code: "INVALID_CURRENCY_CODE",
                message: format!("Currency '{raw}' must be a 3-letter ISO-4217 code"),
            });
        }
        let arr: [u8; 3] = bytes.try_into().map_err(|_| EngineError::Validation {
            code: "INVALID_CURRENCY_CODE",
            message: format!("Currency '{raw}' must be a 3-letter ISO-4217 code"),
        })?;
        Ok(Self(arr))
    }

    pub fn as_str(&self) -> &str {
        // Safe because `CurrencyCode` only constructs from valid ASCII letters.
        std::str::from_utf8(&self.0).unwrap_or("INR")
    }

    /// Strict 4-tier ISO-4217 payment minor-unit precision:
    /// - 0-decimal (17 currencies): `BIF, CLP, DJF, GNF, IRR, JPY, KMF, KRW, MGA, PYG, RWF, UGX, VND, VUV, XAF, XOF, XPF`
    /// - 3-decimal (7 currencies): `BHD, IQD, JOD, KWD, LYD, OMR, TND`
    /// - 4-decimal (1 currency): `CLF`
    /// - 2-decimal (all remaining, including `INR`, `USD`, `IDR`, `PKR`, `HUF`, `COP`)
    pub fn decimal_digits(&self) -> u8 {
        match self.as_str() {
            "BIF" | "CLP" | "DJF" | "GNF" | "IRR" | "JPY" | "KMF" | "KRW" | "MGA" | "PYG"
            | "RWF" | "UGX" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
            "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
            "CLF" => 4,
            _ => 2,
        }
    }

    pub fn is_zero_decimal(&self) -> bool {
        self.decimal_digits() == 0
    }

    pub fn is_three_decimal(&self) -> bool {
        self.decimal_digits() == 3
    }

    pub fn is_four_decimal(&self) -> bool {
        self.decimal_digits() == 4
    }

    /// Exact integer scale divisor for 1 major currency unit (`1`, `100`, `1_000`, `10_000`).
    pub fn minor_unit_scale(&self) -> u32 {
        match self.decimal_digits() {
            0 => 1,
            3 => 1_000,
            4 => 10_000,
            _ => 100,
        }
    }

    /// Returns 3-digit ISO-4217 numeric currency code (e.g. `"356"` for `INR`, `"840"` for `USD`).
    pub fn iso_4217_numeric(&self) -> Option<&'static str> {
        match self.as_str() {
            "AED" => Some("784"),
            "AFN" => Some("971"),
            "ALL" => Some("008"),
            "AMD" => Some("051"),
            "ANG" => Some("532"),
            "AOA" => Some("973"),
            "ARS" => Some("032"),
            "AUD" => Some("036"),
            "AWG" => Some("533"),
            "AZN" => Some("944"),
            "BAM" => Some("977"),
            "BBD" => Some("052"),
            "BDT" => Some("050"),
            "BGN" => Some("975"),
            "BHD" => Some("048"),
            "BIF" => Some("108"),
            "BMD" => Some("060"),
            "BND" => Some("096"),
            "BOB" => Some("068"),
            "BRL" => Some("986"),
            "BSD" => Some("044"),
            "BTN" => Some("064"),
            "BWP" => Some("072"),
            "BYN" => Some("933"),
            "BZD" => Some("084"),
            "CAD" => Some("124"),
            "CDF" => Some("976"),
            "CHF" => Some("756"),
            "CLF" => Some("990"),
            "CLP" => Some("152"),
            "CNY" => Some("156"),
            "COP" => Some("170"),
            "CRC" => Some("188"),
            "CUC" => Some("931"),
            "CUP" => Some("192"),
            "CVE" => Some("132"),
            "CZK" => Some("203"),
            "DJF" => Some("262"),
            "DKK" => Some("208"),
            "DOP" => Some("214"),
            "DZD" => Some("012"),
            "EGP" => Some("818"),
            "ERN" => Some("232"),
            "ETB" => Some("230"),
            "EUR" => Some("978"),
            "FJD" => Some("242"),
            "FKP" => Some("238"),
            "GBP" => Some("826"),
            "GEL" => Some("981"),
            "GHS" => Some("936"),
            "GIP" => Some("292"),
            "GMD" => Some("270"),
            "GNF" => Some("324"),
            "GTQ" => Some("320"),
            "GYD" => Some("328"),
            "HKD" => Some("344"),
            "HNL" => Some("340"),
            "HRK" => Some("191"),
            "HTG" => Some("332"),
            "HUF" => Some("348"),
            "IDR" => Some("360"),
            "ILS" => Some("376"),
            "INR" => Some("356"),
            "IQD" => Some("368"),
            "IRR" => Some("364"),
            "ISK" => Some("352"),
            "JMD" => Some("388"),
            "JOD" => Some("400"),
            "JPY" => Some("392"),
            "KES" => Some("404"),
            "KGS" => Some("417"),
            "KHR" => Some("116"),
            "KMF" => Some("174"),
            "KPW" => Some("408"),
            "KRW" => Some("410"),
            "KWD" => Some("414"),
            "KYD" => Some("136"),
            "KZT" => Some("398"),
            "LAK" => Some("418"),
            "LBP" => Some("422"),
            "LKR" => Some("144"),
            "LRD" => Some("430"),
            "LSL" => Some("426"),
            "LYD" => Some("434"),
            "MAD" => Some("504"),
            "MDL" => Some("498"),
            "MGA" => Some("969"),
            "MKD" => Some("807"),
            "MMK" => Some("104"),
            "MNT" => Some("496"),
            "MOP" => Some("446"),
            "MRU" => Some("929"),
            "MUR" => Some("480"),
            "MVR" => Some("462"),
            "MWK" => Some("454"),
            "MXN" => Some("484"),
            "MYR" => Some("458"),
            "MZN" => Some("943"),
            "NAD" => Some("516"),
            "NGN" => Some("566"),
            "NIO" => Some("558"),
            "NOK" => Some("578"),
            "NPR" => Some("524"),
            "NZD" => Some("554"),
            "OMR" => Some("512"),
            "PAB" => Some("590"),
            "PEN" => Some("604"),
            "PGK" => Some("598"),
            "PHP" => Some("608"),
            "PKR" => Some("586"),
            "PLN" => Some("985"),
            "PYG" => Some("600"),
            "QAR" => Some("634"),
            "RON" => Some("946"),
            "RSD" => Some("941"),
            "RUB" => Some("643"),
            "RWF" => Some("646"),
            "SAR" => Some("682"),
            "SBD" => Some("090"),
            "SCR" => Some("690"),
            "SDG" => Some("938"),
            "SEK" => Some("752"),
            "SGD" => Some("702"),
            "SHP" => Some("654"),
            "SLE" => Some("925"),
            "SLL" => Some("694"),
            "SOS" => Some("706"),
            "SRD" => Some("968"),
            "SSP" => Some("728"),
            "STD" => Some("678"),
            "STN" => Some("930"),
            "SVC" => Some("222"),
            "SYP" => Some("760"),
            "SZL" => Some("748"),
            "THB" => Some("764"),
            "TJS" => Some("972"),
            "TMT" => Some("934"),
            "TND" => Some("788"),
            "TOP" => Some("776"),
            "TRY" => Some("949"),
            "TTD" => Some("780"),
            "TWD" => Some("901"),
            "TZS" => Some("834"),
            "UAH" => Some("980"),
            "UGX" => Some("800"),
            "USD" => Some("840"),
            "UYU" => Some("858"),
            "UZS" => Some("860"),
            "VES" => Some("928"),
            "VND" => Some("704"),
            "VUV" => Some("548"),
            "WST" => Some("882"),
            "XAF" => Some("950"),
            "XCD" => Some("951"),
            "XOF" => Some("952"),
            "XPF" => Some("953"),
            "YER" => Some("886"),
            "ZAR" => Some("710"),
            "ZMW" => Some("967"),
            "ZWL" => Some("932"),
            _ => None,
        }
    }

    /// Formats minor-unit integer amount to major decimal string using exact integer math
    /// (zero floating-point drift and zero `u32` overflow on D1 amounts).
    pub fn format_minor_amount(&self, amount_minor: i64) -> Result<String, EngineError> {
        Paise(amount_minor).validate_d1_safe()?;
        let digits = self.decimal_digits();
        let sign = if amount_minor < 0 { "-" } else { "" };
        let abs_val = i128::from(amount_minor).unsigned_abs();
        if digits == 0 {
            return Ok(format!("{sign}{abs_val}"));
        }
        let scale = u128::from(self.minor_unit_scale());
        let whole = abs_val / scale;
        let frac = abs_val % scale;
        let width = usize::from(digits);
        Ok(format!("{sign}{whole}.{frac:0width$}"))
    }
}

impl Default for CurrencyCode {
    fn default() -> Self {
        Self::INR
    }
}

impl fmt::Display for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for CurrencyCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CurrencyCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Currency-tagged monetary value (forbids mixing INR & USD silently).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    pub amount: Paise,
    pub currency: CurrencyCode,
}

impl Money {
    pub fn new(amount: Paise, currency: CurrencyCode) -> Result<Self, EngineError> {
        amount.validate_d1_safe()?;
        Ok(Self { amount, currency })
    }

    pub fn inr(paise: i64) -> Result<Self, EngineError> {
        Self::new(Paise(paise), CurrencyCode::INR)
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self, EngineError> {
        if self.currency != rhs.currency {
            return Err(EngineError::CurrencyMismatch {
                expected: self.currency.to_string(),
                got: rhs.currency.to_string(),
            });
        }
        Ok(Self {
            amount: self.amount.checked_add(rhs.amount)?,
            currency: self.currency,
        })
    }

    pub fn checked_sub(self, rhs: Self) -> Result<Self, EngineError> {
        if self.currency != rhs.currency {
            return Err(EngineError::CurrencyMismatch {
                expected: self.currency.to_string(),
                got: rhs.currency.to_string(),
            });
        }
        Ok(Self {
            amount: self.amount.checked_sub(rhs.amount)?,
            currency: self.currency,
        })
    }
}

/// Typestate marker: monetary total recomputed & sealed by authoritative server pricing.
/// Functions that charge gateways or persist order totals require `VerifiedServerAmount`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedServerAmount(Money);

impl VerifiedServerAmount {
    /// Only server pricing/checkout calculators construct this after recomputing lines & promos.
    pub fn seal(money: Money) -> Result<Self, EngineError> {
        if money.amount.0 < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_VERIFIED_AMOUNT",
                message: "Verified server total cannot be negative".to_string(),
            });
        }
        Ok(Self(money))
    }

    pub fn into_inner(self) -> Money {
        self.0
    }

    pub fn as_money(&self) -> &Money {
        &self.0
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn money_blocks_cross_currency_math_and_keeps_cgst_sgst_equal() {
        let inr = Money::inr(50_000).expect("inr");
        let usd = Money::new(Paise(1_000), CurrencyCode::USD).expect("usd");
        assert!(matches!(
            inr.checked_add(usd),
            Err(EngineError::CurrencyMismatch { .. })
        ));

        // 101 paise total GST -> 50 + 50 + 1 round-off (CGST always equals SGST)
        let (cgst, sgst, round_off) = Paise::split_equal_cgst_sgst(Paise(101)).expect("split");
        assert_eq!(cgst, sgst);
        assert_eq!(cgst, Paise(50));
        assert_eq!(round_off, Paise(1));
        assert_eq!(cgst.0 + sgst.0 + round_off.0, 101);
    }

    #[test]
    fn paise_enforces_d1_safe_bounds_and_bps_rounding() {
        assert!(Paise(D1_MAX_SAFE_INT + 1).validate_d1_safe().is_err());
        assert!(matches!(Paise(i64::MIN).validate_d1_safe(), Err(EngineError::MathOverflow)));
        // 18% GST of 555 paise = 99.9 -> rounds half-up to 100 paise
        assert_eq!(Paise(555).mul_bps_half_up(1_800).expect("bps"), Paise(100));
    }

    #[test]
    fn currency_four_tier_decimals_iso_numeric_and_exact_formatting() {
        // Fixes IDR precision: 2 decimals (not 0), BDT/INR = 2, JPY/VND/VUV = 0, KWD/IQD = 3, CLF = 4.
        assert_eq!(CurrencyCode::IDR.decimal_digits(), 2);
        assert_eq!(CurrencyCode::INR.decimal_digits(), 2);
        assert_eq!(CurrencyCode::parse("bdt").expect("bdt").decimal_digits(), 2);
        assert_eq!(CurrencyCode::JPY.decimal_digits(), 0);
        assert_eq!(CurrencyCode::parse("VUV").expect("vuv").decimal_digits(), 0);
        assert_eq!(CurrencyCode::KWD.decimal_digits(), 3);
        assert_eq!(CurrencyCode::parse("IQD").expect("iqd").decimal_digits(), 3);
        assert_eq!(CurrencyCode::CLF.decimal_digits(), 4);

        assert_eq!(CurrencyCode::INR.iso_4217_numeric(), Some("356"));
        assert_eq!(CurrencyCode::parse("BDT").expect("bdt").iso_4217_numeric(), Some("050"));
        assert_eq!(CurrencyCode::IDR.iso_4217_numeric(), Some("360"));
        assert_eq!(CurrencyCode::USD.iso_4217_numeric(), Some("840"));
        assert_eq!(CurrencyCode::CLF.iso_4217_numeric(), Some("990"));

        // Exact integer formatting exceeds u32::MAX cleanly without float loss.
        assert_eq!(
            CurrencyCode::INR.format_minor_amount(500_000_000_099).expect("big inr"),
            "5000000000.99"
        );
        assert_eq!(CurrencyCode::JPY.format_minor_amount(1_500).expect("jpy"), "1500");
        assert_eq!(CurrencyCode::KWD.format_minor_amount(1_250).expect("kwd"), "1.250");
        assert_eq!(CurrencyCode::CLF.format_minor_amount(-10_045).expect("clf"), "-1.0045");
    }
}
