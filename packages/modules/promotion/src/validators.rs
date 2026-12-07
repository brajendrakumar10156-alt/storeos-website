//! Promotion code normalization, tenant HMAC blind-index helpers, pattern complexity validation,
//! lane AST filtering, and integer/BPS bounds checks.

use crate::errors::PromotionModuleError;
use crate::models::PromotionLane;
use crate::models_rules::{RuleAstNode, RulePredicate};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{EngineError, Paise};
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCodePattern {
    pub prefix: String,
    pub tokens: Vec<char>,
    pub suffix: String,
}

/// Normalizes a promotion code cleanly (`3..=32` ASCII uppercase alphanumeric/`_`/`-`).
pub fn normalize_coupon_code(raw: &str) -> Result<String, EngineError> {
    let code = raw.trim().to_ascii_uppercase();
    let valid = (3..=32).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !valid {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_COUPON_CODE",
            message: "Coupon code must be 3..=32 ASCII alphanumeric/'_'/'-' chars".to_string(),
        }
        .into());
    }
    Ok(code)
}

/// Computes a tenant-scoped keyed HMAC-SHA256 blind index for coupon lookup (`zeroize`-safe).
pub fn hmac_code_hex(
    shop_id: &str,
    pepper: &[u8],
    normalized_code: &str,
) -> Result<String, EngineError> {
    let clean_shop = shop_id.trim();
    if clean_shop.is_empty() {
        return Err(PromotionModuleError::Validation {
            code: "EMPTY_SHOP_ID",
            message: "Shop ID is required for code HMAC".to_string(),
        }
        .into());
    }
    let msg = Zeroizing::new(format!("storeos:promo:code:v1:{clean_shop}:{normalized_code}"));
    compute_hmac_sha256_hex(pepper, msg.as_bytes())
}

/// Computes a tenant-scoped keyed HMAC-SHA256 blind index for customer email/phone/alias identity.
pub fn hmac_identity_hex(
    shop_id: &str,
    pepper: &[u8],
    raw_identity: &str,
) -> Result<String, EngineError> {
    let norm = raw_identity.trim().to_ascii_lowercase();
    if norm.is_empty() || norm.len() > 256 {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_CUSTOMER_IDENTITY",
            message: "Identity string must be 1..=256 characters".to_string(),
        }
        .into());
    }
    let msg = Zeroizing::new(format!("storeos:promo:id:v1:{}:{norm}", shop_id.trim()));
    compute_hmac_sha256_hex(pepper, msg.as_bytes())
}

/// Constant-time string comparison for HMAC verification (backed by `constant_time_eq`).
pub fn verify_code_hmac_ct(a: &str, b: &str) -> bool {
    a.len() == b.len() && constant_time_eq::constant_time_eq(a.as_bytes(), b.as_bytes())
}

/// Validates batch coupon pattern (`%s` = `[A-Z]`, `%d` = `[0-9]`, literals allowed) and enforces
/// `0.5 * total_possibilities >= requested_count + blacklist_count` against brute-force guessing.
pub fn validate_code_pattern(
    pattern: &str,
    requested_count: i64,
    blacklist_count: i64,
) -> Result<ParsedCodePattern, EngineError> {
    let clean = pattern.trim();
    if clean.is_empty() || clean.len() > 48 || requested_count < 1 || blacklist_count < 0 {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_CODE_PATTERN",
            message: "Pattern length must be 1..=48 and requested_count >= 1".to_string(),
        }
        .into());
    }

    let mut raw_parts: Vec<(bool, char)> = Vec::new();
    let mut chars = clean.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let Some(kind) = chars.next() else {
                return Err(PromotionModuleError::Validation {
                    code: "INVALID_CODE_PATTERN",
                    message: "Dangling '%' in coupon pattern".to_string(),
                }
                .into());
            };
            if kind != 's' && kind != 'd' {
                return Err(PromotionModuleError::Validation {
                    code: "INVALID_CODE_PATTERN",
                    message: format!("Unsupported token '%{kind}' (expected %s or %d)"),
                }
                .into());
            }
            raw_parts.push((true, kind));
        } else if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
            raw_parts.push((false, ch.to_ascii_uppercase()));
        } else {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_CODE_PATTERN",
                message: "Literal pattern characters must be alphanumeric/'_'/'-'".to_string(),
            }
            .into());
        }
    }

    let first_token = raw_parts.iter().position(|(is_tok, _)| *is_tok);
    let last_token = raw_parts.iter().rposition(|(is_tok, _)| *is_tok);
    let (Some(first_idx), Some(last_idx)) = (first_token, last_token) else {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_CODE_PATTERN",
            message: "Pattern must include at least one %s or %d token".to_string(),
        }
        .into());
    };

    let mut prefix = String::new();
    let mut tokens = Vec::new();
    let mut suffix = String::new();
    let mut possibilities: u128 = 1;
    let mut rand_slots: u32 = 0;

    for (idx, (is_tok, ch)) in raw_parts.into_iter().enumerate() {
        if idx < first_idx {
            prefix.push(ch);
        } else if idx <= last_idx {
            tokens.push(ch);
            if is_tok {
                rand_slots = rand_slots.saturating_add(1);
                let radix: u128 = if ch == 's' { 26 } else { 10 };
                possibilities = possibilities.saturating_mul(radix);
            }
        } else {
            suffix.push(ch);
        }
    }

    let needed = u128::try_from(requested_count)
        .unwrap_or(u128::MAX)
        .saturating_add(u128::try_from(blacklist_count).unwrap_or(0));
    if rand_slots == 0 || (possibilities / 2) < needed {
        return Err(PromotionModuleError::Validation {
            code: "PATTERN_NOT_COMPLEX_ENOUGH",
            message: "Pattern entropy is too low for requested batch size (0.5 complexity floor)"
                .to_string(),
        }
        .into());
    }

    Ok(ParsedCodePattern {
        prefix,
        tokens,
        suffix,
    })
}

/// Masks a coupon string safely for admin audit displays (`DI****VIP`).
pub fn mask_code_display(code: &str) -> String {
    let trimmed = code.trim();
    let len = trimmed.chars().count();
    if len <= 4 {
        return "****".to_string();
    }
    let head: String = trimmed.chars().take(2).collect();
    let tail: String = trimmed.chars().skip(len.saturating_sub(3)).collect();
    format!("{head}****{tail}")
}

/// Validates integer basis points within `0..=10_000`.
pub fn validate_bps(bps: u16, field: &str) -> Result<u16, EngineError> {
    if bps > 10_000 {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_BPS",
            message: format!("Field '{field}' bps ({bps}) must be <= 10000"),
        }
        .into());
    }
    Ok(bps)
}

/// Validates signed minor currency bounds against Cloudflare D1's `2^53 - 1` limit.
pub fn validate_safe_minor(val: i64, field: &str) -> Result<i64, EngineError> {
    Paise(val).validate_d1_safe().map(|p| p.0).map_err(|_| {
        PromotionModuleError::Validation {
            code: "D1_SAFE_INT_EXCEEDED",
            message: format!("Field '{field}' exceeds Cloudflare D1 53-bit integer limit"),
        }
        .into()
    })
}

/// Rejects lane-incompatible predicates upfront (e.g. BIN/UPI rules on LineCatalog promos).
pub fn validate_ast_predicates_for_lane(
    lane: PromotionLane,
    ast: &RuleAstNode,
) -> Result<(), EngineError> {
    match ast {
        RuleAstNode::All { children }
        | RuleAstNode::Any { children }
        | RuleAstNode::Xor { children } => {
            for child in children {
                validate_ast_predicates_for_lane(lane, child)?;
            }
            Ok(())
        }
        RuleAstNode::Not { child } => validate_ast_predicates_for_lane(lane, child),
        RuleAstNode::MatchAllLineItems { predicate, .. } => {
            validate_ast_predicates_for_lane(lane, predicate)
        }
        RuleAstNode::FilterGoods { .. } => Ok(()),
        RuleAstNode::Predicate(pred) => {
            let is_payment_pred = matches!(
                pred,
                RulePredicate::PaymentMethodKindIn { .. }
                    | RulePredicate::PaymentIsPrepaid { .. }
                    | RulePredicate::PaymentBinPrefixIn { .. }
                    | RulePredicate::PaymentCardNetworkIn { .. }
                    | RulePredicate::PaymentIssuerBankIn { .. }
                    | RulePredicate::PaymentCardTypeIn { .. }
                    | RulePredicate::PaymentCardSegmentIn { .. }
                    | RulePredicate::PaymentUpiAppIn { .. }
                    | RulePredicate::PaymentUpiHandleIn { .. }
                    | RulePredicate::PaymentUpiSourceIn { .. }
                    | RulePredicate::PaymentWalletIn { .. }
                    | RulePredicate::PaymentEmiTenureIn { .. }
            );
            if is_payment_pred && matches!(lane, PromotionLane::LineCatalog | PromotionLane::BundleSetBuyGet) {
                return Err(PromotionModuleError::Validation {
                    code: "LANE_PREDICATE_MISMATCH",
                    message: format!("Payment instrument predicates are not valid in {lane} lane"),
                }
                .into());
            }
            Ok(())
        }
    }
}

/// Validates a non-negative integer minor amount within Cloudflare D1 53-bit safe range.
pub fn validate_non_neg_safe_minor(val: i64, field: &str) -> Result<i64, EngineError> {
    if val < 0 {
        return Err(PromotionModuleError::Validation {
            code: "NEGATIVE_MINOR_AMOUNT",
            message: format!("Field '{field}' cannot be negative"),
        }
        .into());
    }
    validate_safe_minor(val, field)
}

/// Validates optional `(starts_at_ms, ends_at_ms)` ordering so inverted schedules fail upfront.
pub fn validate_schedule_window(
    starts_at_ms: Option<i64>,
    ends_at_ms: Option<i64>,
) -> Result<(), EngineError> {
    if let (Some(s), Some(e)) = (starts_at_ms, ends_at_ms)
        && e <= s
    {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_SCHEDULE_WINDOW",
            message: "ends_at_ms must be greater than starts_at_ms".to_string(),
        }
        .into());
    }
    Ok(())
}

/// Returns true iff `attribute` maps to an implemented evaluator in `eval_single_flat_rule`.
pub fn is_supported_flat_rule_attribute(attribute: &str) -> bool {
    matches!(
        attribute.trim().to_ascii_lowercase().as_str(),
        "customer_group"
            | "customer_group_id"
            | "customer.groups.id"
            | "customer_id"
            | "sales_channel"
            | "sales_channel_id"
            | "country_code"
            | "shipping_address.country_code"
            | "region.countries.iso_2"
            | "province_code"
            | "shipping_address.province_code"
            | "postal_prefix"
            | "shipping_address.postal_code"
            | "currency_code"
            | "product_id"
            | "items.product_id"
            | "variant_id"
            | "items.variant_id"
            | "category_id"
            | "items.product.categories.id"
            | "collection_id"
            | "items.product.collection_id"
            | "tag_id"
            | "items.product.tags.id"
            | "hsn_code"
            | "seller_id"
            | "visit_path"
            | "min_subtotal"
    )
}

/// Rejects typoed or unimplemented flat rule attributes and invalid operators on creation/update.
pub fn validate_flat_rule_input(attribute: &str, operator: &str) -> Result<(), EngineError> {
    if !is_supported_flat_rule_attribute(attribute) {
        return Err(PromotionModuleError::Validation {
            code: "UNSUPPORTED_RULE_ATTRIBUTE",
            message: format!("Unsupported promotion rule attribute '{attribute}'"),
        }
        .into());
    }
    if operator.trim().parse::<crate::models_rules::RuleOp>().is_err() {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_RULE_OPERATOR",
            message: format!("Invalid promotion rule operator '{operator}'"),
        }
        .into());
    }
    Ok(())
}

/// Validates that a raw JSON payload parses strictly as a JSON array (`[]`).
pub fn parse_json_array_str(raw: &str, field: &str) -> Result<serde_json::Value, EngineError> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| PromotionModuleError::Validation {
            code: "INVALID_JSON_ARRAY",
            message: format!("Field '{field}' is not valid JSON: {e}"),
        })?;
    if !val.is_array() {
        return Err(PromotionModuleError::Validation {
            code: "INVALID_JSON_ARRAY",
            message: format!("Field '{field}' must be a JSON array"),
        }
        .into());
    }
    Ok(val)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::models::PromoBitmask;
    use storeos_kernel::types::D1_MAX_SAFE_INT;

    #[test]
    fn bitmask_preserves_v1_bits_and_validators_enforce_bounds_and_complexity() {
        assert_eq!(PromoBitmask::PREPAID_ONLY.bits(), 1 << 0);
        assert_eq!(PromoBitmask::FIRST_ORDER.bits(), 1 << 1);
        assert_eq!(PromoBitmask::EXCLUDE_SALE.bits(), 1 << 2);
        assert_eq!(PromoBitmask::STACKABLE.bits(), 1 << 3);
        assert_eq!(PromoBitmask::EXCLUSIVE.bits(), 1 << 4);

        let code = normalize_coupon_code("  diwali_20-vip ").expect("valid code");
        assert_eq!(code, "DIWALI_20-VIP");
        assert!(normalize_coupon_code("a").is_err());
        assert!(normalize_coupon_code("BAD CODE!").is_err());

        let h1 = hmac_code_hex("shop_1", b"pepper-secret", &code).expect("hmac 1");
        let h2 = hmac_code_hex("shop_2", b"pepper-secret", &code).expect("hmac 2");
        assert!(verify_code_hmac_ct(&h1, &h1));
        assert!(!verify_code_hmac_ct(&h1, &h2));

        assert!(validate_code_pattern("VIP-%d%d", 100, 0).is_err());
        let parsed = validate_code_pattern("VIP-%s%s-%d%d%d%d-IN", 500, 0).expect("complex pattern");
        assert_eq!(parsed.prefix, "VIP-");
        assert_eq!(parsed.tokens, vec!['s', 's', '-', 'd', 'd', 'd', 'd']);
        assert_eq!(parsed.suffix, "-IN");

        assert_eq!(validate_bps(5000, "shared_platform_bps").expect("50%"), 5000);
        assert!(validate_bps(10001, "shared_platform_bps").is_err());
        assert!(validate_safe_minor(D1_MAX_SAFE_INT + 1, "limit_minor").is_err());

        let bad_ast = RuleAstNode::Predicate(RulePredicate::PaymentBinPrefixIn {
            prefixes: vec!["411111".to_string()],
        });
        assert!(validate_ast_predicates_for_lane(PromotionLane::LineCatalog, &bad_ast).is_err());
    }
}
