//! Leaf predicate evaluation, line filtering, temporal `chrono` math, and pattern wildcards.

use crate::engine_rules::EvalWorkingLine;
use crate::models::{PromoBitmask, PromotionRecord};
use crate::models_inputs::{PromotionEvalContext, PromotionLineInput};
use crate::models_rules::{
    FilterAggregate, LineFilterSpec, RuleAstNode, RuleOp, RulePredicate,
};
use chrono::{DateTime, Datelike, FixedOffset, Timelike};

pub fn line_matches_filter(
    line: &PromotionLineInput,
    running_line_minor: i64,
    filter: &LineFilterSpec,
) -> bool {
    let unit_price = if line.quantity > 0 {
        running_line_minor / line.quantity
    } else {
        line.unit_price_minor
    };
    if !filter.product_ids.is_empty() && !contains_ci(&filter.product_ids, &line.product_id) {
        return false;
    }
    if !filter.variant_ids.is_empty() && !contains_ci(&filter.variant_ids, &line.variant_id) {
        return false;
    }
    if !filter.category_ids.is_empty() && !any_overlap(&filter.category_ids, &line.category_ids) {
        return false;
    }
    if !filter.collection_ids.is_empty()
        && !any_overlap(&filter.collection_ids, &line.collection_ids)
    {
        return false;
    }
    if !filter.tag_ids.is_empty() && !any_overlap(&filter.tag_ids, &line.tag_ids) {
        return false;
    }
    if !filter.hsn_codes.is_empty()
        && !line
            .hsn_code
            .as_deref()
            .is_some_and(|h| contains_ci(&filter.hsn_codes, h))
    {
        return false;
    }
    if !filter.seller_ids.is_empty()
        && !line
            .seller_id
            .as_deref()
            .is_some_and(|s| contains_ci(&filter.seller_ids, s))
    {
        return false;
    }
    if filter.min_unit_price_minor.is_some_and(|m| unit_price < m)
        || filter.max_unit_price_minor.is_some_and(|m| unit_price > m)
    {
        return false;
    }
    if filter.exclude_sale_items
        && (line.has_materialized_catalog_discount
            || line.compare_at_unit_minor.is_some_and(|c| c > line.unit_price_minor))
    {
        return false;
    }
    true
}

pub fn eval_ast_node(
    ctx: &PromotionEvalContext,
    promo: Option<&PromotionRecord>,
    running_subtotal_minor: i64,
    working_lines: &[EvalWorkingLine<'_>],
    line_idx_scope: Option<usize>,
    node: &RuleAstNode,
) -> bool {
    match node {
        RuleAstNode::All { children } => children.iter().all(|c| {
            eval_ast_node(ctx, promo, running_subtotal_minor, working_lines, line_idx_scope, c)
        }),
        RuleAstNode::Any { children } => {
            !children.is_empty()
                && children.iter().any(|c| {
                    eval_ast_node(ctx, promo, running_subtotal_minor, working_lines, line_idx_scope, c)
                })
        }
        RuleAstNode::Xor { children } => {
            let hits = children
                .iter()
                .filter(|c| {
                    eval_ast_node(ctx, promo, running_subtotal_minor, working_lines, line_idx_scope, c)
                })
                .count();
            hits == 1
        }
        RuleAstNode::Not { child } => {
            !eval_ast_node(ctx, promo, running_subtotal_minor, working_lines, line_idx_scope, child)
        }
        RuleAstNode::MatchAllLineItems {
            min_should_match,
            predicate,
        } => {
            if working_lines.is_empty() {
                return false;
            }
            let matched = (0..working_lines.len())
                .filter(|&idx| {
                    eval_ast_node(
                        ctx,
                        promo,
                        running_subtotal_minor,
                        working_lines,
                        Some(idx),
                        predicate,
                    )
                })
                .count();
            if *min_should_match == 0 {
                matched == working_lines.len()
            } else {
                matched >= *min_should_match
            }
        }
        RuleAstNode::FilterGoods {
            filter,
            aggregate,
            op,
            values,
        } => {
            let filtered: Vec<&EvalWorkingLine<'_>> = working_lines
                .iter()
                .filter(|w| line_matches_filter(w.input, w.running_total_minor, filter))
                .collect();
            let metric = match aggregate {
                FilterAggregate::Count => i64::try_from(filtered.len()).unwrap_or(i64::MAX),
                FilterAggregate::Subtotal => {
                    filtered.iter().fold(0_i64, |acc, w| acc.saturating_add(w.running_total_minor))
                }
                FilterAggregate::TotalQuantity => {
                    filtered.iter().fold(0_i64, |acc, w| acc.saturating_add(w.input.quantity))
                }
                FilterAggregate::TotalWeightGrams => filtered.iter().fold(0_i64, |acc, w| {
                    acc.saturating_add(w.input.weight_grams.saturating_mul(w.input.quantity))
                }),
            };
            cmp_numeric(metric, *op, values)
        }
        RuleAstNode::Predicate(pred) => eval_predicate(
            ctx,
            promo,
            running_subtotal_minor,
            working_lines,
            line_idx_scope,
            pred,
        ),
    }
}

fn eval_predicate(
    ctx: &PromotionEvalContext,
    promo: Option<&PromotionRecord>,
    running_subtotal_minor: i64,
    working_lines: &[EvalWorkingLine<'_>],
    line_idx_scope: Option<usize>,
    pred: &RulePredicate,
) -> bool {
    let scoped: Vec<&EvalWorkingLine<'_>> = match line_idx_scope {
        Some(idx) => working_lines.get(idx).into_iter().collect(),
        None => working_lines.iter().collect(),
    };
    match pred {
        RulePredicate::CartSubtotal { op, values } => cmp_numeric(running_subtotal_minor, *op, values),
        RulePredicate::CartQuantity { op, values } => {
            let q = working_lines.iter().fold(0_i64, |a, w| a.saturating_add(w.input.quantity));
            cmp_numeric(q, *op, values)
        }
        RulePredicate::CartWeightGrams { op, values } => {
            let g = working_lines.iter().fold(0_i64, |a, w| {
                a.saturating_add(w.input.weight_grams.saturating_mul(w.input.quantity))
            });
            cmp_numeric(g, *op, values)
        }
        RulePredicate::CartVolumeCm3 { op, values } => {
            let v = working_lines.iter().fold(0_i64, |a, w| {
                a.saturating_add(w.input.volume_cm3.saturating_mul(w.input.quantity))
            });
            cmp_numeric(v, *op, values)
        }
        RulePredicate::CurrencyCodeIn { codes } => contains_ci(codes, ctx.currency_code.as_str()),
        RulePredicate::CountryCodeIn { codes } => {
            ctx.country_code.as_deref().is_some_and(|c| contains_ci(codes, c))
        }
        RulePredicate::ProvinceCodeIn { codes } => {
            ctx.province_code.as_deref().is_some_and(|p| contains_ci(codes, p))
        }
        RulePredicate::PostalPrefixIn { prefixes } => ctx
            .postal_code
            .as_deref()
            .is_some_and(|z| prefixes.iter().any(|p| z.starts_with(p.trim()))),
        RulePredicate::SalesChannelIn { channel_ids } => ctx
            .sales_channel_id
            .as_deref()
            .is_some_and(|c| contains_ci(channel_ids, c)),
        RulePredicate::CustomerGroupIn { group_ids } => any_overlap(group_ids, &ctx.customer_group_ids),
        RulePredicate::CustomerIdIn { customer_ids } => ctx
            .customer_id
            .as_ref()
            .is_some_and(|id| contains_ci(customer_ids, id.as_str())),
        RulePredicate::CustomerIsFirstOrder { expected } => {
            let has_id = ctx.customer_id.is_some() || ctx.customer_identity_hmac.is_some();
            has_id && ((ctx.completed_orders_count == 0) == *expected)
        }
        RulePredicate::CustomerCompletedOrders { op, values } => {
            cmp_numeric(ctx.completed_orders_count, *op, values)
        }
        RulePredicate::CustomerDaysSinceLastOrder { op, values } => ctx
            .days_since_last_completed_order
            .is_some_and(|d| cmp_numeric(d, *op, values)),
        RulePredicate::CustomerLifetimeSpendMinor { op, values } => {
            cmp_numeric(ctx.lifetime_paid_spend_minor, *op, values)
        }
        RulePredicate::CustomerIsStaff { expected } => ctx.is_staff == *expected,
        RulePredicate::LineHasProduct { op, ids } => {
            eval_line_set(&scoped, *op, ids, |l| vec![l.product_id.as_str()])
        }
        RulePredicate::LineHasVariant { op, ids } => {
            eval_line_set(&scoped, *op, ids, |l| vec![l.variant_id.as_str()])
        }
        RulePredicate::LineHasCategory { op, ids } => {
            eval_line_set(&scoped, *op, ids, |l| l.category_ids.iter().map(String::as_str).collect())
        }
        RulePredicate::LineHasCollection { op, ids } => eval_line_set(&scoped, *op, ids, |l| {
            l.collection_ids.iter().map(String::as_str).collect()
        }),
        RulePredicate::LineHasTag { op, ids } => {
            eval_line_set(&scoped, *op, ids, |l| l.tag_ids.iter().map(String::as_str).collect())
        }
        RulePredicate::LineHasHsn { op, codes } => eval_line_set(&scoped, *op, codes, |l| {
            l.hsn_code.as_deref().into_iter().collect()
        }),
        RulePredicate::LineHasSeller { op, seller_ids } => {
            eval_line_set(&scoped, *op, seller_ids, |l| {
                l.seller_id.as_deref().into_iter().collect()
            })
        }
        RulePredicate::LineMinQty { min_qty } => scoped.iter().all(|w| w.input.quantity >= *min_qty),
        RulePredicate::PaymentMethodKindIn { kinds } => ctx
            .payment
            .as_ref()
            .is_some_and(|p| contains_ci(kinds, &p.method_kind)),
        RulePredicate::PaymentIsPrepaid { expected } => ctx
            .payment
            .as_ref()
            .is_some_and(|p| p.is_server_verified_prepaid() == *expected),
        RulePredicate::PaymentBinPrefixIn { prefixes } => ctx.payment.as_ref().is_some_and(|p| {
            p.card_bin
                .as_deref()
                .is_some_and(|b| prefixes.iter().any(|pf| b.starts_with(pf.trim())))
        }),
        RulePredicate::PaymentCardNetworkIn { networks } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.card_network.as_deref()),
            networks,
        ),
        RulePredicate::PaymentIssuerBankIn { banks } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.issuer_bank_code.as_deref()),
            banks,
        ),
        RulePredicate::PaymentCardTypeIn { types } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.card_type.as_deref()),
            types,
        ),
        RulePredicate::PaymentCardSegmentIn { segments } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.card_segment.as_deref()),
            segments,
        ),
        RulePredicate::PaymentUpiAppIn { apps } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.upi_app_name.as_deref()),
            apps,
        ),
        RulePredicate::PaymentUpiHandleIn { handles } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.upi_handle_suffix.as_deref()),
            handles,
        ),
        RulePredicate::PaymentUpiSourceIn { sources } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.upi_source.as_deref()),
            sources,
        ),
        RulePredicate::PaymentWalletIn { providers } => opt_field_in(
            ctx.payment.as_ref().and_then(|p| p.wallet_provider.as_deref()),
            providers,
        ),
        RulePredicate::PaymentEmiTenureIn { months } => ctx
            .payment
            .as_ref()
            .and_then(|p| p.emi_tenure_months)
            .is_some_and(|m| months.contains(&m)),
        RulePredicate::VisitPathMatches { patterns } => ctx
            .visit_path
            .as_deref()
            .is_some_and(|vp| patterns.iter().any(|pat| wildcard_match(pat, vp))),
        RulePredicate::DateRangeMs { start_ms, end_ms } => {
            start_ms.is_none_or(|s| ctx.eval_time_ms >= s)
                && end_ms.is_none_or(|e| ctx.eval_time_ms < e)
        }
        RulePredicate::WeekdayIn { iso_weekdays } => eval_local_dt(ctx)
            .is_some_and(|dt| iso_weekdays.contains(&(dt.weekday().number_from_monday() as u8))),
        RulePredicate::TimeOfDayBetween { from_min, to_min } => eval_local_dt(ctx).is_some_and(|dt| {
            let now_min = (dt.hour() * 60 + dt.minute()) as u16;
            if from_min <= to_min {
                now_min >= *from_min && now_min <= *to_min
            } else {
                now_min >= *from_min || now_min <= *to_min
            }
        }),
        RulePredicate::BitmaskRequired { flags } => {
            let req = PromoBitmask::from_bits_truncate(*flags);
            let actual = promo.map_or_else(PromoBitmask::empty, |p| p.bitmask);
            actual.contains(req)
        }
    }
}

fn eval_local_dt(ctx: &PromotionEvalContext) -> Option<DateTime<FixedOffset>> {
    let utc = DateTime::from_timestamp_millis(ctx.eval_time_ms)?;
    let offset = FixedOffset::east_opt(ctx.timezone_offset_secs)?;
    Some(utc.with_timezone(&offset))
}

fn eval_line_set<'a>(
    lines: &[&EvalWorkingLine<'a>],
    op: RuleOp,
    targets: &[String],
    extract: impl Fn(&'a PromotionLineInput) -> Vec<&'a str>,
) -> bool {
    let hit = lines.iter().any(|w| {
        extract(w.input).iter().any(|val| match op {
            RuleOp::Prefix => targets
                .iter()
                .any(|p| val.trim().to_ascii_lowercase().starts_with(&p.trim().to_ascii_lowercase())),
            RuleOp::MatchesPattern => targets.iter().any(|p| wildcard_match(p, val)),
            _ => contains_ci(targets, val),
        })
    });
    match op {
        RuleOp::Nin | RuleOp::Ne => !hit,
        RuleOp::Empty => lines.iter().all(|w| extract(w.input).is_empty()),
        _ => hit,
    }
}

pub fn cmp_numeric(val: i64, op: RuleOp, targets: &[i64]) -> bool {
    match (op, targets.first().copied(), targets.get(1).copied()) {
        (RuleOp::Eq, Some(a), _) => val == a,
        (RuleOp::Ne, Some(a), _) => val != a,
        (RuleOp::Gt, Some(a), _) => val > a,
        (RuleOp::Gte, Some(a), _) => val >= a,
        (RuleOp::Lt, Some(a), _) => val < a,
        (RuleOp::Lte, Some(a), _) => val <= a,
        (RuleOp::Between, Some(lo), Some(hi)) => val >= lo && val <= hi,
        (RuleOp::In, _, _) => targets.contains(&val),
        (RuleOp::Nin, _, _) => !targets.contains(&val),
        _ => false,
    }
}

pub fn contains_ci(list: &[String], needle: &str) -> bool {
    let t = needle.trim();
    list.iter().any(|x| x.trim().eq_ignore_ascii_case(t))
}

pub fn any_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| contains_ci(b, x))
}

fn opt_field_in(field: Option<&str>, list: &[String]) -> bool {
    field.is_some_and(|v| contains_ci(list, v))
}

pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<u8> = pattern.trim().to_ascii_lowercase().into_bytes();
    let t: Vec<u8> = text.trim().to_ascii_lowercase().into_bytes();
    let (mut pi, mut ti) = (0_usize, 0_usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0_usize;
    while ti < t.len() {
        if p.get(pi) == Some(&b'*') {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < p.len() && p.get(pi) == t.get(ti) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while p.get(pi) == Some(&b'*') {
        pi += 1;
    }
    pi == p.len()
}
