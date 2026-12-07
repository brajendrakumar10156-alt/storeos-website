//! Service operations for `price_sets`, `prices`, `price_rules`, and 1P EU Omnibus history.

use crate::inputs::{CreatePriceSetInput, PriceSetFilter, UpsertPriceInput};
use crate::models::{HydratedPriceSetDto, PriceDto, PriceHistoryEntryDto};
use crate::price_row_sql::{build_history_insert_stmt, prepare_price_row};
use crate::repository::{opt_text_sql, PricingRepository};
use crate::validators::validate_volume_ladder;
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, PaginatedResponse, PriceId, PriceSetId, RequestContext};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, dedup_typed_ids, guard_read, guard_write,
    normalize_optional_clean, OutboxMutation,
};

pub async fn create_price_set(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreatePriceSetInput,
    now_ms: i64,
) -> Result<HydratedPriceSetDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "price_set", "create")?;
    let title = normalize_optional_clean(input.title, "INVALID_PRICE_SET_TITLE", "title", 128)?;
    let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;
    let set_id = PriceSetId::new();

    let mut stmts = vec![SqlStmt::new(
        "INSERT INTO price_sets (id, shop_id, variant_id, title, metadata_json, version, created_at_ms, updated_at_ms)
         VALUES (?, ?, ?, ?, ?, 1, ?, ?)",
        vec![
            (&set_id).into(),
            (&ctx.shop_id).into(),
            (&input.variant_id).into(),
            opt_text_sql(title.as_deref()),
            meta_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )];

    let mut prepared_prices = Vec::with_capacity(input.prices.len());
    for row_in in &input.prices {
        if row_in.price_list_id.is_some() {
            return Err(EngineError::Validation {
                code: "USE_PRICE_LIST_ENDPOINT",
                message: "create_price_set only accepts base prices (price_list_id must be None)".to_string(),
            });
        }
        let prep = prepare_price_row(ctx, &set_id, row_in, None, now_ms)?;
        stmts.extend(prep.stmts);
        prepared_prices.push((prep.dto, prep.history_entry));
    }

    let check_dtos: Vec<PriceDto> = prepared_prices.iter().map(|(d, _)| d.clone()).collect();
    validate_volume_ladder(&check_dtos)?;
    for (_, hist_opt) in &prepared_prices {
        if let Some(hist) = hist_opt {
            stmts.push(build_history_insert_stmt(hist));
        }
    }

    let outbox_event = match check_dtos.first() {
        Some(first) => OutboxMutation::from_event(DomainEvent::PriceUpdated {
            shop_id: ctx.shop_id.clone(),
            price_set_id: set_id.clone(),
            currency: first.currency_code,
            new_amount_minor: first.amount_minor,
        })?,
        None => OutboxMutation::named(
            "pricing.price_set_created",
            serde_json::json!({ "price_set_id": set_id, "variant_id": input.variant_id }),
        ),
    };

    commit_with_outbox(store, sink, ctx, stmts, outbox_event, now_ms).await?;
    retrieve_price_set(store, ctx, &set_id).await
}

pub async fn retrieve_price_set(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    id: &PriceSetId,
) -> Result<HydratedPriceSetDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price_set", "read")?;
    let set = PricingRepository::find_price_set_by_id(store, &ctx.shop_id, id, false)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "price_set".to_string(),
            id: id.to_string(),
        })?;
    let mut hydrated = PricingRepository::hydrate_price_sets(store, &ctx.shop_id, vec![set], false).await?;
    hydrated
        .pop()
        .ok_or_else(|| EngineError::NotFound {
            entity: "price_set".to_string(),
            id: id.to_string(),
        })
}

pub async fn list_price_sets(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    filter: &PriceSetFilter,
) -> Result<PaginatedResponse<HydratedPriceSetDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price_set", "read")?;
    let page = PricingRepository::fetch_price_sets(store, &ctx.shop_id, filter).await?;
    let hydrated =
        PricingRepository::hydrate_price_sets(store, &ctx.shop_id, page.items, filter.with_deleted)
            .await?;
    Ok(PaginatedResponse {
        items: hydrated,
        count: page.count,
        offset: page.offset,
        limit: page.limit,
        next_cursor: None,
    })
}

pub async fn upsert_prices(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    price_set_id: &PriceSetId,
    inputs: Vec<UpsertPriceInput>,
    now_ms: i64,
) -> Result<HydratedPriceSetDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "price", "update")?;
    if inputs.is_empty() {
        return retrieve_price_set(store, ctx, price_set_id).await;
    }

    let set = PricingRepository::find_price_set_by_id(store, &ctx.shop_id, price_set_id, false)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "price_set".to_string(),
            id: price_set_id.to_string(),
        })?;
    let existing_prices = PricingRepository::fetch_prices_for_sets(
        store,
        &ctx.shop_id,
        std::slice::from_ref(&set.id),
        false,
    )
    .await?;
    let existing_by_id: HashMap<String, PriceDto> = existing_prices
        .iter()
        .map(|p| (p.id.as_str().to_string(), p.clone()))
        .collect();

    let mut merged_map = existing_by_id.clone();
    let mut stmts = Vec::new();
    let mut first_updated: Option<&PriceDto> = None;

    for row_in in &inputs {
        let existing_opt = match &row_in.id {
            Some(pid) => Some(
                existing_by_id
                    .get(pid.as_str())
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "price".to_string(),
                        id: pid.to_string(),
                    })?,
            ),
            None => None,
        };
        let prep = prepare_price_row(ctx, &set.id, row_in, existing_opt, now_ms)?;
        stmts.extend(prep.stmts);
        if let Some(hist) = prep.history_entry {
            stmts.push(build_history_insert_stmt(&hist));
        }
        merged_map.insert(prep.dto.id.as_str().to_string(), prep.dto);
    }

    let merged_all: Vec<PriceDto> = merged_map.into_values().collect();
    validate_volume_ladder(&merged_all)?;
    if let Some(first_in) = inputs.first() {
        first_updated = merged_all
            .iter()
            .find(|p| p.currency_code == first_in.currency_code);
    }

    let outbox = match first_updated {
        Some(p) => OutboxMutation::from_event(DomainEvent::PriceUpdated {
            shop_id: ctx.shop_id.clone(),
            price_set_id: set.id.clone(),
            currency: p.currency_code,
            new_amount_minor: p.amount_minor,
        })?,
        None => OutboxMutation::named(
            "pricing.prices_upserted",
            serde_json::json!({ "price_set_id": set.id }),
        ),
    };
    commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    retrieve_price_set(store, ctx, price_set_id).await
}

pub async fn soft_delete_prices(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    price_ids: Vec<PriceId>,
    now_ms: i64,
) -> Result<usize, EngineError> {
    guard_write(ctx, &ctx.shop_id, "price", "delete")?;
    let unique = dedup_typed_ids(&price_ids);
    if unique.is_empty() {
        return Ok(0);
    }
    let mut stmts = Vec::with_capacity(unique.len() * 2);
    for pid in &unique {
        stmts.push(SqlStmt::new(
            "UPDATE prices SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), pid.into()],
        ));
        stmts.push(SqlStmt::new(
            "UPDATE price_rules SET deleted_at_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND price_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), pid.into()],
        ));
    }
    let count = unique.len();
    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "pricing.prices_deleted",
            serde_json::json!({ "count": count }),
        ),
        now_ms,
    )
    .await?;
    Ok(count)
}

pub async fn list_price_histories(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    price_set_id: &PriceSetId,
    limit: i64,
) -> Result<Vec<PriceHistoryEntryDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price", "read")?;
    PricingRepository::fetch_price_history(store, &ctx.shop_id, price_set_id, limit).await
}
