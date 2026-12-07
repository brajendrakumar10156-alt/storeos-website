//! Sub-national region specificity matcher (`postal_exact > postal_range > province > country`),
//! active rate time-window & customer-group filter, 7-tier rule precedence, & parent combinability.

use crate::models::{TaxLineTargetKind, TaxRateDto, TaxRateRuleDto, TaxRateRuleReference, TaxRegionDto, TaxScope};
use crate::models_inputs::TaxCalculationContext;
use crate::validators::normalize_opt_province;
use std::collections::{HashMap, HashSet};
use storeos_kernel::types::TaxRegionId;

#[derive(Clone, Debug)]
pub struct RuleMatchTarget {
    pub target_kind: TaxLineTargetKind,
    pub product_id: Option<String>,
    pub product_type_id: Option<String>,
    pub category_ids: Vec<String>,
    pub collection_ids: Vec<String>,
    pub tag_ids: Vec<String>,
    pub hsn_code: Option<String>,
    pub is_service: bool,
    pub shipping_option_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GeoSpecificity {
    CountryRoot = 0,
    Province = 1,
    PostalRange = 2,
    PostalExact = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum RuleTier {
    PrimaryEntity = 1,
    ProductType = 2,
    TaxonomyOrHsn = 3,
    RegionDefault = 4,
}

struct RankedRate<'a> {
    geo: GeoSpecificity,
    tier: RuleTier,
    has_group_match: bool,
    rate: &'a TaxRateDto,
    region: &'a TaxRegionDto,
}

pub fn resolve_matching_regions<'a>(
    regions: &'a [TaxRegionDto],
    ctx: &TaxCalculationContext,
) -> Vec<(GeoSpecificity, &'a TaxRegionDto)> {
    let target_country = ctx.country_code.trim().to_ascii_uppercase();
    let target_prov = normalize_opt_province(&target_country, ctx.province_code.as_deref(), true)
        .ok()
        .flatten();
    let clean_postal = ctx
        .postal_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase);
    let numeric_postal = clean_postal
        .as_deref()
        .and_then(|p| p.parse::<i64>().ok());

    let active: Vec<&TaxRegionDto> = regions
        .iter()
        .filter(|r| r.deleted_at_ms.is_none() && r.country_code.eq_ignore_ascii_case(&target_country))
        .collect();

    let has_country_root = active.iter().any(|r| {
        r.parent_id.is_none()
            && r.province_code.is_none()
            && r.postal_pattern.is_none()
            && r.postal_range_start.is_none()
    });
    if !has_country_root {
        return Vec::new();
    }

    let mut matched = Vec::new();
    for reg in active {
        let prov_ok = match (&reg.province_code, &target_prov) {
            (None, _) => true,
            (Some(rp), Some(tp)) => rp.eq_ignore_ascii_case(tp),
            (Some(_), None) => false,
        };
        if !prov_ok {
            continue;
        }

        if let Some(ref pat) = reg.postal_pattern {
            if let Some(ref p) = clean_postal
                && postal_pattern_matches(pat, p)
            {
                matched.push((GeoSpecificity::PostalExact, reg));
            }
            continue;
        }

        if let (Some(start), Some(end)) = (reg.postal_range_start, reg.postal_range_end) {
            if let Some(num) = numeric_postal
                && num >= start
                && num <= end
            {
                matched.push((GeoSpecificity::PostalRange, reg));
            }
            continue;
        }

        if reg.province_code.is_some() {
            matched.push((GeoSpecificity::Province, reg));
        } else {
            matched.push((GeoSpecificity::CountryRoot, reg));
        }
    }
    matched
}

fn postal_pattern_matches(pattern: &str, postal: &str) -> bool {
    let pat = pattern.trim().to_ascii_uppercase();
    if pat == "*" {
        return true;
    }
    for token in pat.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if let Some(prefix) = token.strip_suffix('*') {
            if postal.starts_with(prefix) {
                return true;
            }
        } else if token == postal {
            return true;
        }
    }
    false
}

fn scope_matches(rate_scope: TaxScope, target: &RuleMatchTarget) -> bool {
    match target.target_kind {
        TaxLineTargetKind::ShippingMethod => {
            matches!(rate_scope, TaxScope::All | TaxScope::Shipping)
        }
        TaxLineTargetKind::LineItem => match rate_scope {
            TaxScope::All => true,
            TaxScope::Service => target.is_service,
            TaxScope::Goods => !target.is_service,
            TaxScope::Shipping | TaxScope::Commission => false,
        },
        TaxLineTargetKind::Fee | TaxLineTargetKind::Surcharge => {
            matches!(rate_scope, TaxScope::All | TaxScope::Service | TaxScope::Commission)
        }
    }
}

fn best_rule_tier_for_rate(
    rate: &TaxRateDto,
    rules_for_rate: &[&TaxRateRuleDto],
    target: &RuleMatchTarget,
    customer_group_id: Option<&str>,
) -> (Option<RuleTier>, bool) {
    let mut best: Option<RuleTier> = None;
    let mut matched_group_rule = false;
    for rule in rules_for_rate {
        if rule.deleted_at_ms.is_some() {
            continue;
        }
        let tier = match rule.reference {
            TaxRateRuleReference::ShippingOption => {
                if target.target_kind == TaxLineTargetKind::ShippingMethod
                    && target
                        .shipping_option_id
                        .as_deref()
                        .is_some_and(|id| id == rule.reference_id)
                {
                    Some(RuleTier::PrimaryEntity)
                } else {
                    None
                }
            }
            TaxRateRuleReference::Product => {
                if target.target_kind != TaxLineTargetKind::ShippingMethod
                    && target
                        .product_id
                        .as_deref()
                        .is_some_and(|id| id == rule.reference_id)
                {
                    Some(RuleTier::PrimaryEntity)
                } else {
                    None
                }
            }
            TaxRateRuleReference::ProductType => {
                if target
                    .product_type_id
                    .as_deref()
                    .is_some_and(|id| id == rule.reference_id)
                {
                    Some(RuleTier::ProductType)
                } else {
                    None
                }
            }
            TaxRateRuleReference::ProductCategory => {
                target.category_ids.iter().any(|c| c == &rule.reference_id).then_some(RuleTier::TaxonomyOrHsn)
            }
            TaxRateRuleReference::ProductCollection => {
                target.collection_ids.iter().any(|c| c == &rule.reference_id).then_some(RuleTier::TaxonomyOrHsn)
            }
            TaxRateRuleReference::ProductTag => {
                target.tag_ids.iter().any(|t| t == &rule.reference_id).then_some(RuleTier::TaxonomyOrHsn)
            }
            TaxRateRuleReference::HsnPrefix => target
                .hsn_code
                .as_deref()
                .is_some_and(|h| h.starts_with(rule.reference_id.trim()))
                .then_some(RuleTier::TaxonomyOrHsn),
            TaxRateRuleReference::CustomerGroup => {
                let hit = customer_group_id.is_some_and(|cg| cg == rule.reference_id);
                if hit {
                    matched_group_rule = true;
                }
                hit.then_some(RuleTier::PrimaryEntity)
            }
        };
        if let Some(t) = tier {
            best = Some(match best {
                Some(prev) if prev <= t => prev,
                _ => t,
            });
        }
    }
    if best.is_none() && rate.is_default {
        best = Some(RuleTier::RegionDefault);
    }
    (best, matched_group_rule)
}

/// Resolves prioritized applicable `TaxRateDto` entries (including direct-parent combinability).
pub fn resolve_rates_for_target(
    regions: &[TaxRegionDto],
    rates: &[TaxRateDto],
    rules: &[TaxRateRuleDto],
    ctx: &TaxCalculationContext,
    target: &RuleMatchTarget,
) -> Vec<TaxRateDto> {
    let matched_regions = resolve_matching_regions(regions, ctx);
    if matched_regions.is_empty() {
        return Vec::new();
    }
    let reg_map: HashMap<&str, (GeoSpecificity, &TaxRegionDto)> = matched_regions
        .into_iter()
        .map(|(geo, r)| (r.id.as_str(), (geo, r)))
        .collect();

    let mut rules_by_rate: HashMap<&str, Vec<&TaxRateRuleDto>> = HashMap::new();
    for rule in rules {
        if rule.deleted_at_ms.is_none() {
            rules_by_rate
                .entry(rule.tax_rate_id.as_str())
                .or_default()
                .push(rule);
        }
    }

    let mut ranked: Vec<RankedRate<'_>> = Vec::new();
    for rate in rates {
        if rate.deleted_at_ms.is_some() || !scope_matches(rate.tax_scope, target) {
            continue;
        }
        if rate.effective_from_ms.is_some_and(|f| f > ctx.tax_date_ms)
            || rate.expires_at_ms.is_some_and(|e| ctx.tax_date_ms >= e)
        {
            continue;
        }
        let Some(&(geo, region)) = reg_map.get(rate.tax_region_id.as_str()) else {
            continue;
        };

        let group_ok = match (&rate.customer_group_id, &ctx.customer_group_id) {
            (None, _) => true,
            (Some(rg), Some(cg)) => rg == cg,
            (Some(_), None) => false,
        };
        if !group_ok {
            continue;
        }

        let rate_rules = rules_by_rate
            .get(rate.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if let (Some(tier), matched_group_rule) =
            best_rule_tier_for_rate(rate, rate_rules, target, ctx.customer_group_id.as_deref())
        {
            ranked.push(RankedRate {
                geo,
                tier,
                has_group_match: rate.customer_group_id.is_some() || matched_group_rule,
                rate,
                region,
            });
        }
    }

    ranked.sort_by(|a, b| {
        b.geo
            .cmp(&a.geo)
            .then_with(|| a.tier.cmp(&b.tier))
            .then_with(|| b.has_group_match.cmp(&a.has_group_match))
            .then_with(|| a.rate.code.cmp(&b.rate.code))
    });

    let Some(winner) = ranked.first() else {
        return Vec::new();
    };

    let mut out = vec![winner.rate.clone()];
    let mut seen_ids: HashSet<String> = HashSet::from([winner.rate.id.as_str().to_string()]);

    if winner.rate.is_combinable
        && let Some(ref direct_parent_id) = winner.region.parent_id
    {
        append_parent_rate(&ranked, direct_parent_id, &mut out, &mut seen_ids);
    }
    out
}

fn append_parent_rate(
    ranked: &[RankedRate<'_>],
    parent_id: &TaxRegionId,
    out: &mut Vec<TaxRateDto>,
    seen: &mut HashSet<String>,
) {
    if let Some(parent_hit) = ranked
        .iter()
        .find(|cand| &cand.region.id == parent_id && !seen.contains(cand.rate.id.as_str()))
    {
        seen.insert(parent_hit.rate.id.as_str().to_string());
        out.push(parent_hit.rate.clone());
    }
}
