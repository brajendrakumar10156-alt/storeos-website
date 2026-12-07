//! `PriceList` service: Sale/Override/B2B/Volume lists, dynamic `PriceListRule` matching,
//! product assortment scoping, cascading soft-delete cleanup, and single atomic batch price upsert.

use crate::inputs::{
    CreatePriceListInput, CreatePriceListRuleInput, UpdatePriceListInput, UpsertPriceInput,
};
use crate::models::{PriceDto, PriceListDto, PriceListStatus, PriceListType};
use crate::price_row_sql::{build_history_insert_stmt, prepare_price_row};
use crate::repository::{merge_statements_under_d1_cap, opt_i64_sql, PricingRepository};
use crate::validators::{
    validate_list_rules_input, validate_price_list_assortment_safety, validate_price_list_window,
    validate_volume_ladder,
};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, PriceListId, PriceListRuleId, PriceSetId, ProductId, RequestContext, UlidId,
};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, dedup_typed_ids, guard_read, guard_write,
    merge_clean_metadata, require_non_empty, OutboxMutation,
};

pub async fn create_price_list(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreatePriceListInput,
    now_ms: i64,
) -> Result<PriceListDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "price_list", "create")?;
    let title = require_non_empty(&input.title, "INVALID_PRICE_LIST_TITLE", "title", 128)?;
    let description = input.description.trim().chars().take(1024).collect::<String>();
    validate_price_list_window(input.starts_at_ms, input.ends_at_ms)?;
    let product_ids = dedup_typed_ids(&input.product_ids);
    validate_price_list_assortment_safety(&input, &product_ids)?;
    let clean_rules = validate_list_rules_input(&input.rules)?;
    let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;
    let rules_count = i64::try_from(clean_rules.len()).map_err(|_| EngineError::MathOverflow)?;
    let id = PriceListId::new();

    let mut stmts = vec![SqlStmt::new(
        "INSERT INTO price_lists (
            id, shop_id, title, description, list_type, status, precedence_priority, merge_allowed,
            starts_at_ms, ends_at_ms, rules_count, metadata_json, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            title.into(),
            description.into(),
            input.list_type.as_str().into(),
            input.status.as_str().into(),
            input.precedence_priority.into(),
            input.merge_allowed.into(),
            opt_i64_sql(input.starts_at_ms),
            opt_i64_sql(input.ends_at_ms),
            rules_count.into(),
            meta_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )];

    append_rule_and_product_inserts(ctx, &id, &clean_rules, &product_ids, now_ms, &mut stmts)?;
    let stmts = merge_statements_under_d1_cap(stmts)?;

    let outbox = if input.status == PriceListStatus::Active {
        OutboxMutation::from_event(DomainEvent::PriceListActivated {
            shop_id: ctx.shop_id.clone(),
            price_list_id: id.clone(),
        })?
    } else {
        OutboxMutation::named(
            "pricing.price_list_created",
            serde_json::json!({ "price_list_id": id }),
        )
    };
    commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    retrieve_price_list(store, ctx, &id).await
}

pub async fn retrieve_price_list(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    id: &PriceListId,
) -> Result<PriceListDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price_list", "read")?;
    PricingRepository::find_price_list_by_id(store, &ctx.shop_id, id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "price_list".to_string(),
            id: id.to_string(),
        })
}

pub async fn list_price_lists(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    active_only: bool,
) -> Result<Vec<PriceListDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price_list", "read")?;
    PricingRepository::fetch_price_lists(store, &ctx.shop_id, active_only).await
}

pub async fn update_price_list(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpdatePriceListInput,
    now_ms: i64,
) -> Result<PriceListDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "price_list", "update")?;
    let existing =
        PricingRepository::find_price_list_by_id(store, &ctx.shop_id, &input.price_list_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "price_list".to_string(),
                id: input.price_list_id.to_string(),
            })?;
    if input.expected_version != existing.version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict on price_list {}: expected v{}, current v{}",
                existing.id, input.expected_version, existing.version
            ),
        });
    }

    let title = match input.title {
        Some(t) => require_non_empty(&t, "INVALID_PRICE_LIST_TITLE", "title", 128)?,
        None => existing.title.clone(),
    };
    let description = input
        .description
        .map(|d| d.trim().chars().take(1024).collect())
        .unwrap_or_else(|| existing.description.clone());
    let list_type = input.list_type.unwrap_or(existing.list_type);
    let status = input.status.unwrap_or(existing.status);
    let priority = input.precedence_priority.unwrap_or(existing.precedence_priority);
    let merge_allowed = input.merge_allowed.unwrap_or(existing.merge_allowed);
    let starts_at_ms = input.starts_at_ms.unwrap_or(existing.starts_at_ms);
    let ends_at_ms = input.ends_at_ms.unwrap_or(existing.ends_at_ms);
    validate_price_list_window(starts_at_ms, ends_at_ms)?;
    let (_, meta_json) = merge_clean_metadata(input.metadata, existing.metadata.clone())?;

    let new_rules = match input.rules {
        Some(r) => Some(validate_list_rules_input(&r)?),
        None => None,
    };
    let new_prods = input.product_ids.map(|p| dedup_typed_ids(&p));
    let eff_rules_empty = new_rules
        .as_ref()
        .map_or(existing.rules.is_empty(), Vec::is_empty);
    let eff_prods_empty = new_prods
        .as_ref()
        .map_or(existing.product_ids.is_empty(), Vec::is_empty);
    if matches!(list_type, PriceListType::B2bAgreement) && eff_rules_empty {
        return Err(EngineError::Validation {
            code: "B2B_AGREEMENT_REQUIRES_SCOPE_RULES",
            message: "B2B agreement price list must scope at least one company, customer, or group rule".to_string(),
        });
    }
    if matches!(list_type, PriceListType::Sale)
        && eff_rules_empty
        && eff_prods_empty
        && starts_at_ms.is_none()
    {
        return Err(EngineError::Validation {
            code: "UNSCOPED_BLANKET_SALE_FORBIDDEN",
            message: "Unscoped blanket SALE list without rules, products, or schedule is forbidden".to_string(),
        });
    }
    let rules_count = match &new_rules {
        Some(r) => i64::try_from(r.len()).map_err(|_| EngineError::MathOverflow)?,
        None => existing.rules_count,
    };

    let next_ver = existing.version + 1;
    let mut stmts = vec![SqlStmt::new(
        "UPDATE price_lists SET
            title = ?, description = ?, list_type = ?, status = ?, precedence_priority = ?,
            merge_allowed = ?, starts_at_ms = ?, ends_at_ms = ?, rules_count = ?, metadata_json = ?,
            version = ?, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            title.into(),
            description.into(),
            list_type.as_str().into(),
            status.as_str().into(),
            priority.into(),
            merge_allowed.into(),
            opt_i64_sql(starts_at_ms),
            opt_i64_sql(ends_at_ms),
            rules_count.into(),
            meta_json.into(),
            next_ver.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&existing.id).into(),
            input.expected_version.into(),
        ],
    )];

    if let Some(ref rules_vec) = new_rules {
        stmts.push(SqlStmt::new(
            "UPDATE price_list_rules SET deleted_at_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND price_list_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&existing.id).into()],
        ));
        append_rule_and_product_inserts(ctx, &existing.id, rules_vec, &[], now_ms, &mut stmts)?;
    }
    if let Some(ref prods_vec) = new_prods {
        stmts.push(SqlStmt::new(
            "DELETE FROM price_list_products WHERE shop_id = ? AND price_list_id = ?",
            vec![(&ctx.shop_id).into(), (&existing.id).into()],
        ));
        append_rule_and_product_inserts(ctx, &existing.id, &[], prods_vec, now_ms, &mut stmts)?;
    }

    let stmts = merge_statements_under_d1_cap(stmts)?;
    let activated_now = existing.status != PriceListStatus::Active && status == PriceListStatus::Active;
    let outbox = if activated_now || status == PriceListStatus::Active {
        OutboxMutation::from_event(DomainEvent::PriceListActivated {
            shop_id: ctx.shop_id.clone(),
            price_list_id: existing.id.clone(),
        })?
    } else {
        OutboxMutation::named(
            "pricing.price_list_updated",
            serde_json::json!({ "price_list_id": existing.id }),
        )
    };
    let res = commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict updating price_list {}", existing.id),
        });
    }
    retrieve_price_list(store, ctx, &existing.id).await
}

/// Cascades soft-delete cleanly across `price_lists`, `price_list_rules`, `price_list_products`,
/// `prices`, and child `price_rules` in one atomic batch.
pub async fn soft_delete_price_list(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    price_list_id: &PriceListId,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "price_list", "delete")?;
    let existing =
        PricingRepository::find_price_list_by_id(store, &ctx.shop_id, price_list_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "price_list".to_string(),
                id: price_list_id.to_string(),
            })?;

    let stmts = vec![
        SqlStmt::new(
            "UPDATE price_lists SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&existing.id).into()],
        ),
        SqlStmt::new(
            "UPDATE price_list_rules SET deleted_at_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND price_list_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&existing.id).into()],
        ),
        SqlStmt::new(
            "DELETE FROM price_list_products WHERE shop_id = ? AND price_list_id = ?",
            vec![(&ctx.shop_id).into(), (&existing.id).into()],
        ),
        SqlStmt::new(
            "UPDATE price_rules SET deleted_at_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND deleted_at_ms IS NULL
               AND price_id IN (SELECT id FROM prices WHERE shop_id = ? AND price_list_id = ? AND deleted_at_ms IS NULL)",
            vec![
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&ctx.shop_id).into(),
                (&existing.id).into(),
            ],
        ),
        SqlStmt::new(
            "UPDATE prices SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND price_list_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&existing.id).into()],
        ),
    ];

    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "pricing.price_list_deleted",
            serde_json::json!({ "price_list_id": existing.id }),
        ),
        now_ms,
    )
    .await
    .map(|_| ())
}

/// Atomically upserts prices across one or more `PriceSetId`s linked to `price_list_id`
/// in ONE atomic D1 transaction batch.
pub async fn batch_upsert_price_list_prices(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    price_list_id: &PriceListId,
    items: Vec<(PriceSetId, UpsertPriceInput)>,
    now_ms: i64,
) -> Result<usize, EngineError> {
    guard_write(ctx, &ctx.shop_id, "price_list", "update")?;
    if items.is_empty() {
        return Ok(0);
    }
    let _list = PricingRepository::find_price_list_by_id(store, &ctx.shop_id, price_list_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "price_list".to_string(),
            id: price_list_id.to_string(),
        })?;

    let set_ids: Vec<PriceSetId> = items.iter().map(|(ps, _)| ps.clone()).collect();
    let unique_sets = dedup_typed_ids(&set_ids);
    let found_sets = PricingRepository::fetch_price_sets_by_ids(store, &ctx.shop_id, &unique_sets).await?;
    if found_sets.len() != unique_sets.len() {
        return Err(EngineError::NotFound {
            entity: "price_set".to_string(),
            id: "one_or_more_price_sets_missing".to_string(),
        });
    }

    let existing_prices =
        PricingRepository::fetch_prices_for_sets(store, &ctx.shop_id, &unique_sets, false).await?;
    let mut existing_by_id: HashMap<String, PriceDto> = HashMap::new();
    let mut ladder_by_set: HashMap<String, HashMap<String, PriceDto>> = HashMap::new();
    for p in existing_prices {
        existing_by_id.insert(p.id.as_str().to_string(), p.clone());
        ladder_by_set
            .entry(p.price_set_id.as_str().to_string())
            .or_default()
            .insert(p.id.as_str().to_string(), p);
    }

    let mut stmts = Vec::new();
    let upserted_count = items.len();
    for (ps_id, mut row_in) in items {
        row_in.price_list_id = Some(price_list_id.clone());
        let existing_opt = match &row_in.id {
            Some(pid) => Some(existing_by_id.get(pid.as_str()).ok_or_else(|| {
                EngineError::NotFound {
                    entity: "price".to_string(),
                    id: pid.to_string(),
                }
            })?),
            None => None,
        };
        let prep = prepare_price_row(ctx, &ps_id, &row_in, existing_opt, now_ms)?;
        stmts.extend(prep.stmts);
        if let Some(hist) = prep.history_entry {
            stmts.push(build_history_insert_stmt(&hist));
        }
        ladder_by_set
            .entry(ps_id.as_str().to_string())
            .or_default()
            .insert(prep.dto.id.as_str().to_string(), prep.dto);
    }

    for set_map in ladder_by_set.into_values() {
        let rows: Vec<PriceDto> = set_map.into_values().collect();
        validate_volume_ladder(&rows)?;
    }

    let stmts = merge_statements_under_d1_cap(stmts)?;
    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "pricing.price_list_prices_batched",
            serde_json::json!({ "price_list_id": price_list_id, "count": upserted_count }),
        ),
        now_ms,
    )
    .await?;
    Ok(upserted_count)
}

fn append_rule_and_product_inserts(
    ctx: &RequestContext,
    list_id: &PriceListId,
    rules: &[CreatePriceListRuleInput],
    product_ids: &[ProductId],
    now_ms: i64,
    stmts: &mut Vec<SqlStmt>,
) -> Result<(), EngineError> {
    for r in rules {
        let rid = PriceListRuleId::new();
        let json =
            serde_json::to_string(&r.values).map_err(|e| EngineError::Permanent(e.to_string()))?;
        stmts.push(SqlStmt::new(
            "INSERT INTO price_list_rules (id, shop_id, price_list_id, attribute, values_json, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?)",
            vec![
                (&rid).into(),
                (&ctx.shop_id).into(),
                list_id.into(),
                r.attribute.clone().into(),
                json.into(),
                now_ms.into(),
            ],
        ));
    }
    for pid in product_ids {
        let link_id = UlidId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO price_list_products (id, shop_id, price_list_id, product_id, created_at_ms)
             VALUES (?, ?, ?, ?, ?)",
            vec![
                (&link_id).into(),
                (&ctx.shop_id).into(),
                list_id.into(),
                pid.into(),
                now_ms.into(),
            ],
        ));
    }
    Ok(())
}
