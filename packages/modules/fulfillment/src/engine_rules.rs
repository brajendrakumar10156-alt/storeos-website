//! Nested context rule matcher + multi-country GeoZone postal range/wildcard matching.

use crate::models::{FulfillmentAddressDto, GeoZoneDto, GeoZoneType, RuleOperator, ShippingOptionRuleDto};
use chrono::DateTime;
use rust_decimal::Decimal;
use serde_json::Value;
use std::str::FromStr;

/// Resolves dot-separated attribute path (`"cart.subtotal"`, `"customer.tier"`) without panicking.
pub fn pick_value_from_context<'a>(attribute: &str, context: &'a Value) -> Option<&'a Value> {
    let mut cur = context;
    for seg in attribute.split('.') {
        let key = seg.trim();
        if key.is_empty() {
            return None;
        }
        cur = match cur {
            Value::Object(map) => map.get(key)?,
            Value::Array(arr) => {
                let idx = key.parse::<usize>().ok()?;
                arr.get(idx)?
            }
            _ => return None,
        };
    }
    Some(cur)
}

fn scalar_to_cmp_string(val: &Value) -> String {
    match val {
        Value::Null => "null".to_string(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

fn compare_ordered(lhs: &str, rhs: &str) -> Option<std::cmp::Ordering> {
    if let (Ok(a), Ok(b)) = (Decimal::from_str(lhs.trim()), Decimal::from_str(rhs.trim())) {
        return Some(a.cmp(&b));
    }
    if let (Ok(da), Ok(db)) = (
        DateTime::parse_from_rfc3339(lhs.trim()),
        DateTime::parse_from_rfc3339(rhs.trim()),
    ) {
        return Some(da.cmp(&db));
    }
    None
}

/// Evaluates whether all shipping option rules match the provided JSON context.
pub fn is_context_valid(context: &Value, rules: &[ShippingOptionRuleDto]) -> bool {
    rules.iter().all(|rule| eval_single_rule(context, rule))
}

fn eval_single_rule(context: &Value, rule: &ShippingOptionRuleDto) -> bool {
    let ctx_val = pick_value_from_context(&rule.attribute, context)
        .map(scalar_to_cmp_string)
        .unwrap_or_default();

    match rule.operator {
        RuleOperator::In => rule
            .value
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| scalar_to_cmp_string(v) == ctx_val)),
        RuleOperator::Nin => rule
            .value
            .as_array()
            .is_none_or(|arr| !arr.iter().any(|v| scalar_to_cmp_string(v) == ctx_val)),
        RuleOperator::Eq => ctx_val == scalar_to_cmp_string(&rule.value),
        RuleOperator::Ne => ctx_val != scalar_to_cmp_string(&rule.value),
        RuleOperator::Gt | RuleOperator::Gte | RuleOperator::Lt | RuleOperator::Lte => {
            let rhs = scalar_to_cmp_string(&rule.value);
            let Some(ord) = compare_ordered(&ctx_val, &rhs) else {
                return false;
            };
            match rule.operator {
                RuleOperator::Gt => ord.is_gt(),
                RuleOperator::Gte => ord.is_ge(),
                RuleOperator::Lt => ord.is_lt(),
                RuleOperator::Lte => ord.is_le(),
                _ => false,
            }
        }
    }
}

/// Evaluates GeoZone exclusions first, then inclusions across Country / Province / City / Zip.
pub fn matches_geo_zones(geo_zones: &[GeoZoneDto], addr: &FulfillmentAddressDto) -> bool {
    if geo_zones.is_empty() {
        return false;
    }
    let excluded = geo_zones
        .iter()
        .filter(|g| g.is_excluded)
        .any(|g| single_geo_match(g, addr));
    if excluded {
        return false;
    }
    geo_zones
        .iter()
        .filter(|g| !g.is_excluded)
        .any(|g| single_geo_match(g, addr))
}

fn single_geo_match(gz: &GeoZoneDto, addr: &FulfillmentAddressDto) -> bool {
    if !gz
        .country_code
        .trim()
        .eq_ignore_ascii_case(addr.country_code.as_str().trim())
    {
        return false;
    }
    match gz.zone_type {
        GeoZoneType::Country => true,
        GeoZoneType::Province => match (&gz.province_code, &addr.province) {
            (Some(want), Some(have)) => want.trim().eq_ignore_ascii_case(have.trim()),
            _ => false,
        },
        GeoZoneType::City => {
            let prov_ok = gz.province_code.as_deref().is_none_or(|want| {
                addr.province
                    .as_deref()
                    .is_some_and(|have| want.trim().eq_ignore_ascii_case(have.trim()))
            });
            prov_ok
                && match (&gz.city, &addr.city) {
                    (Some(want), Some(have)) => want.trim().eq_ignore_ascii_case(have.trim()),
                    _ => false,
                }
        }
        GeoZoneType::Zip => {
            let Some(code) = addr.postal_code.as_deref().map(str::trim).filter(|s| !s.is_empty())
            else {
                return false;
            };
            if let Some(ref start) = gz.postal_range_start {
                return match_postal_range(
                    addr.country_code.as_str(),
                    code,
                    start.trim(),
                    gz.postal_range_end.as_deref().map(str::trim),
                );
            }
            if let Some(ref expr) = gz.postal_expression {
                return expr
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .any(|pat| match_postal_pattern(code, pat));
            }
            false
        }
    }
}

fn match_postal_pattern(code: &str, pattern: &str) -> bool {
    let up_code = code.trim().to_ascii_uppercase();
    let up_pat = pattern.trim().to_ascii_uppercase();
    if let Some(exact) = up_pat.strip_suffix('$') {
        return up_code == exact;
    }
    if up_pat.contains('*') || up_pat.contains('?') {
        return wildcard_match(up_pat.as_bytes(), up_code.as_bytes());
    }
    up_code.starts_with(&up_pat)
}

fn wildcard_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut match_t) = (None, 0usize);
    while t < text.len() {
        if pat.get(p) == Some(&b'?') || pat.get(p) == text.get(t) {
            p += 1;
            t += 1;
        } else if pat.get(p) == Some(&b'*') {
            star = Some(p);
            match_t = t;
            p += 1;
        } else if let Some(sp) = star {
            p = sp + 1;
            match_t += 1;
            t = match_t;
        } else {
            return false;
        }
    }
    while pat.get(p) == Some(&b'*') {
        p += 1;
    }
    p == pat.len()
}

fn match_postal_range(country: &str, code: &str, start: &str, end: Option<&str>) -> bool {
    let c = code.trim().to_ascii_uppercase();
    let s = start.trim().to_ascii_uppercase();
    let e = end.map(|v| v.trim().to_ascii_uppercase());

    if matches!(country.to_ascii_uppercase().as_str(), "GB" | "IM" | "GG" | "JE") {
        let Some(pc) = parse_uk_postcode(&c) else {
            return false;
        };
        let Some(ps) = parse_uk_postcode(&s) else {
            return false;
        };
        return match e.as_deref().and_then(parse_uk_postcode) {
            Some(pe) => pc >= ps && pc <= pe,
            None => pc >= ps,
        };
    }

    if let (Ok(nc), Ok(ns)) = (c.parse::<i64>(), s.parse::<i64>()) {
        return match e.as_deref().and_then(|v| v.parse::<i64>().ok()) {
            Some(ne) => nc >= ns && nc <= ne,
            None => nc >= ns,
        };
    }

    match e {
        Some(ref ev) => c.as_str() >= s.as_str() && c.as_str() <= ev.as_str(),
        None => c.as_str() >= s.as_str(),
    }
}

/// Parses UK postcode sections: area letters (1..2), district digits (`u32`), optional suffix, inward code.
fn parse_uk_postcode(raw: &str) -> Option<(String, u32, String, String)> {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    if clean.len() < 5 {
        return None;
    }
    let split = clean.len().checked_sub(3)?;
    let (outward, inward) = clean.split_at(split);
    let mut ib = inward.bytes();
    if !ib.next()?.is_ascii_digit() || !ib.next()?.is_ascii_alphabetic() || !ib.next()?.is_ascii_alphabetic() {
        return None;
    }
    let mut area = String::new();
    let mut dist = String::new();
    let mut suffix = String::new();
    for ch in outward.chars() {
        if dist.is_empty() && ch.is_ascii_alphabetic() {
            area.push(ch);
        } else if suffix.is_empty() && ch.is_ascii_digit() {
            dist.push(ch);
        } else if ch.is_ascii_alphabetic() && suffix.is_empty() {
            suffix.push(ch);
        } else {
            return None;
        }
    }
    if !(1..=2).contains(&area.len()) || dist.is_empty() {
        return None;
    }
    let num = dist.parse::<u32>().ok()?;
    Some((area, num, suffix, inward.to_string()))
}
