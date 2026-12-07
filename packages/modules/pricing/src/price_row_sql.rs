//! SQL row preparation for `prices` / `price_rules` OCC upserts and 1P EU Omnibus `price_histories`.

use crate::inputs::UpsertPriceInput;
use crate::models::{FormulaMode, PriceDto, PriceHistoryEntryDto, PriceRuleDto};
use crate::precision::resolve_upsert_amount;
use crate::repository::{opt_i64_sql, opt_id_sql, opt_text_sql};
use crate::validators::{
    validate_margin_and_discount_bounds, validate_price_rules_input, validate_quantity_bounds,
};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    EngineError, PriceHistoryId, PriceRuleId, PriceSetId, RequestContext, VariantId,
};
use storeos_mod_common::normalize_optional_clean;

pub(crate) struct PreparedPriceRow {
    pub dto: PriceDto,
    pub stmts: Vec<SqlStmt>,
    pub history_entry: Option<PriceHistoryEntryDto>,
}

pub(crate) fn prepare_price_row(
    ctx: &RequestContext,
    price_set_id: &PriceSetId,
    input: &UpsertPriceInput,
    existing: Option<&PriceDto>,
    now_ms: i64,
) -> Result<PreparedPriceRow, EngineError> {
    let (amount_minor, raw_amount_str) = resolve_upsert_amount(
        input.currency_code,
        input.amount_major_str.as_deref(),
        input.amount_minor,
    )?;
    let (min_qty, max_qty) = validate_quantity_bounds(input.min_quantity, input.max_quantity)?;
    validate_margin_and_discount_bounds(input, amount_minor)?;
    let clean_rules = validate_price_rules_input(&input.rules)?;
    let title = normalize_optional_clean(input.title.clone(), "INVALID_PRICE_TITLE", "title", 128)?;
    let rules_count = i64::try_from(clean_rules.len()).map_err(|_| EngineError::MathOverflow)?;

    let (price_id, next_version, stmts) = match existing {
        Some(prev) => {
            let expected = input.expected_version.unwrap_or(prev.version);
            if expected != prev.version {
                return Err(EngineError::Conflict {
                    message: format!(
                        "OCC conflict on price {}: expected v{}, current v{}",
                        prev.id, expected, prev.version
                    ),
                });
            }
            let next_ver = prev.version + 1;
            let update_stmt = SqlStmt::new(
                "UPDATE prices SET
                    price_list_id = ?, title = ?, currency_code = ?, amount_minor = ?, raw_amount_str = ?,
                    compare_at_minor = ?, cost_minor = ?, min_margin_minor = ?, max_margin_minor = ?,
                    max_discount_bps = ?, formula_mode = ?, formula_bps = ?, formula_round_multiple = ?,
                    formula_surcharge_minor = ?, min_quantity = ?, max_quantity = ?, seller_id = ?,
                    rules_count = ?, version = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    opt_id_sql(input.price_list_id.as_ref()),
                    opt_text_sql(title.as_deref()),
                    input.currency_code.as_str().into(),
                    amount_minor.into(),
                    raw_amount_str.clone().into(),
                    opt_i64_sql(input.compare_at_minor),
                    opt_i64_sql(input.cost_minor),
                    opt_i64_sql(input.min_margin_minor),
                    opt_i64_sql(input.max_margin_minor),
                    opt_i64_sql(input.max_discount_bps),
                    input.formula_mode.as_str().into(),
                    input.formula_bps.into(),
                    opt_i64_sql(input.formula_round_multiple),
                    input.formula_surcharge_minor.into(),
                    min_qty.into(),
                    opt_i64_sql(max_qty),
                    opt_id_sql(input.seller_id.as_ref()),
                    rules_count.into(),
                    next_ver.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&prev.id).into(),
                    expected.into(),
                ],
            );
            let clear_rules = SqlStmt::new(
                "UPDATE price_rules SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND price_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&prev.id).into()],
            );
            (prev.id.clone(), next_ver, vec![update_stmt, clear_rules])
        }
        None => {
            let new_id = input.id.clone().unwrap_or_default();
            let insert_stmt = SqlStmt::new(
                "INSERT INTO prices (
                    id, shop_id, price_set_id, price_list_id, title, currency_code, amount_minor, raw_amount_str,
                    compare_at_minor, cost_minor, min_margin_minor, max_margin_minor, max_discount_bps,
                    formula_mode, formula_bps, formula_round_multiple, formula_surcharge_minor,
                    min_quantity, max_quantity, seller_id, rules_count, version, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
                vec![
                    (&new_id).into(),
                    (&ctx.shop_id).into(),
                    price_set_id.into(),
                    opt_id_sql(input.price_list_id.as_ref()),
                    opt_text_sql(title.as_deref()),
                    input.currency_code.as_str().into(),
                    amount_minor.into(),
                    raw_amount_str.clone().into(),
                    opt_i64_sql(input.compare_at_minor),
                    opt_i64_sql(input.cost_minor),
                    opt_i64_sql(input.min_margin_minor),
                    opt_i64_sql(input.max_margin_minor),
                    opt_i64_sql(input.max_discount_bps),
                    input.formula_mode.as_str().into(),
                    input.formula_bps.into(),
                    opt_i64_sql(input.formula_round_multiple),
                    input.formula_surcharge_minor.into(),
                    min_qty.into(),
                    opt_i64_sql(max_qty),
                    opt_id_sql(input.seller_id.as_ref()),
                    rules_count.into(),
                    now_ms.into(),
                ],
            );
            (new_id, 1, vec![insert_stmt])
        }
    };

    let mut all_stmts = stmts;
    let mut rule_dtos = Vec::with_capacity(clean_rules.len());
    for r in clean_rules {
        let rid = PriceRuleId::new();
        all_stmts.push(SqlStmt::new(
            "INSERT INTO price_rules (id, shop_id, price_id, attribute, value, operator, priority, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&rid).into(),
                (&ctx.shop_id).into(),
                (&price_id).into(),
                r.attribute.clone().into(),
                r.value.clone().into(),
                r.operator.as_str().into(),
                r.priority.into(),
                now_ms.into(),
            ],
        ));
        rule_dtos.push(PriceRuleDto {
            id: rid,
            shop_id: ctx.shop_id.clone(),
            price_id: price_id.clone(),
            attribute: r.attribute,
            value: r.value,
            operator: r.operator,
            priority: r.priority,
            updated_at_ms: now_ms,
        });
    }

    let dto = PriceDto {
        id: price_id,
        shop_id: ctx.shop_id.clone(),
        price_set_id: price_set_id.clone(),
        price_list_id: input.price_list_id.clone(),
        title,
        currency_code: input.currency_code,
        amount_minor,
        raw_amount_str,
        compare_at_minor: input.compare_at_minor,
        cost_minor: input.cost_minor,
        min_margin_minor: input.min_margin_minor,
        max_margin_minor: input.max_margin_minor,
        max_discount_bps: input.max_discount_bps,
        formula_mode: input.formula_mode,
        formula_bps: input.formula_bps,
        formula_round_multiple: input.formula_round_multiple,
        formula_surcharge_minor: input.formula_surcharge_minor,
        min_quantity: min_qty,
        max_quantity: max_qty,
        seller_id: input.seller_id.clone(),
        rules_count,
        rules: rule_dtos,
        version: next_version,
        updated_at_ms: now_ms,
    };

    let history_entry = if input.seller_id.is_none()
        && matches!(input.formula_mode, FormulaMode::Fixed)
    {
        Some(PriceHistoryEntryDto {
            id: PriceHistoryId::new(),
            shop_id: ctx.shop_id.clone(),
            price_set_id: price_set_id.clone(),
            variant_id: VariantId::new(),
            currency_code: input.currency_code,
            amount_minor,
            compare_at_minor: input.compare_at_minor,
            seller_id: None,
            reason: if input.price_list_id.is_some() {
                "PRICE_LIST_SET".to_string()
            } else {
                "BASE_PRICE_SET".to_string()
            },
            recorded_at_ms: now_ms,
        })
    } else {
        None
    };

    Ok(PreparedPriceRow {
        dto,
        stmts: all_stmts,
        history_entry,
    })
}

pub(crate) fn build_history_insert_stmt(entry: &PriceHistoryEntryDto) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO price_histories (id, shop_id, price_set_id, variant_id, currency_code, amount_minor, compare_at_minor, seller_id, reason, recorded_at_ms)
         VALUES (?, ?, ?, COALESCE((SELECT variant_id FROM price_sets WHERE shop_id = ? AND id = ? LIMIT 1), ?), ?, ?, ?, ?, ?, ?)",
        vec![
            (&entry.id).into(),
            (&entry.shop_id).into(),
            (&entry.price_set_id).into(),
            (&entry.shop_id).into(),
            (&entry.price_set_id).into(),
            (&entry.variant_id).into(),
            entry.currency_code.as_str().into(),
            entry.amount_minor.into(),
            opt_i64_sql(entry.compare_at_minor),
            opt_id_sql(entry.seller_id.as_ref()),
            entry.reason.clone().into(),
            entry.recorded_at_ms.into(),
        ],
    )
}
