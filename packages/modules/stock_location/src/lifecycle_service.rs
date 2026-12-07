//! Soft-delete/restore (protecting `Store.default_location_id` & `is_default`), hard-purge,
//! and fulfillment-set linking for `storeos-stock-location`.

use crate::models::{StockLocationDto, StockLocationFilter};
use crate::repository::StockLocationRepository;
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, LocationId, RequestContext, ShopId, UlidId, MAX_PAGE_SIZE};
use storeos_mod_common::{
    commit_with_outbox, dedup_typed_ids, guard_owner_or_admin, guard_write, row_opt_str,
    OutboxMutation,
};

const WRITE_CHUNK_SIZE: usize = 20;
const LOOKUP_CHUNK_SIZE: usize = 50;

pub struct StockLocationLifecycleService;

impl StockLocationLifecycleService {
    pub async fn soft_delete_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[LocationId],
        now_ms: i64,
    ) -> Result<Vec<LocationId>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "delete")?;
        let clean_ids = dedup_typed_ids(ids);
        if clean_ids.is_empty() {
            return Ok(Vec::new());
        }

        ensure_not_store_default(store, &ctx.shop_id, &clean_ids).await?;
        let targets = fetch_locations_by_ids(store, &ctx.shop_id, &clean_ids, false).await?;
        if targets.is_empty() {
            return Ok(Vec::new());
        }

        for loc in &targets {
            if loc.is_default {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Cannot delete default stock location '{}'; promote another location to default first",
                        loc.id
                    ),
                });
            }
        }

        let has_sc_links =
            StockLocationRepository::table_exists(store, "sales_channel_stock_locations").await?;
        let mut stmts = Vec::with_capacity(targets.len() * 5);
        let mut deleted_ids = Vec::with_capacity(targets.len());
        for loc in targets {
            stmts.push(SqlStmt::new(
                "UPDATE stock_locations SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&loc.id).into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE stock_location_service_zones SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&loc.id).into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE stock_location_fulfillment_sets SET deleted_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&loc.id).into()],
            ));
            if has_sc_links {
                stmts.push(SqlStmt::new(
                    "UPDATE sales_channel_stock_locations SET deleted_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&loc.id).into()],
                ));
            }
            if let Some(ref aid) = loc.address_id {
                stmts.push(SqlStmt::new(
                    "UPDATE stock_location_addresses SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), aid.into()],
                ));
            }
            deleted_ids.push(loc.id);
        }

        StockLocationRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "stock_location.deleted",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": deleted_ids }),
            ),
            now_ms,
        )
        .await?;
        Ok(deleted_ids)
    }

    pub async fn restore_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[LocationId],
        now_ms: i64,
    ) -> Result<Vec<LocationId>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "restore")?;
        let clean_ids = dedup_typed_ids(ids);
        if clean_ids.is_empty() {
            return Ok(Vec::new());
        }

        let all = fetch_locations_by_ids(store, &ctx.shop_id, &clean_ids, true).await?;
        let targets: Vec<StockLocationDto> = all
            .into_iter()
            .filter(|loc| loc.deleted_at_ms.is_some())
            .collect();
        if targets.is_empty() {
            return Ok(Vec::new());
        }

        let mut batch_names = HashSet::with_capacity(targets.len());
        let mut lower_names = Vec::with_capacity(targets.len());
        let mut addr_ids = Vec::new();
        for loc in &targets {
            let lower = loc.name.to_ascii_lowercase();
            if !batch_names.insert(lower.clone()) {
                return Err(EngineError::Conflict {
                    message: format!("Duplicate deleted location name '{}' in restore batch", loc.name),
                });
            }
            lower_names.push(lower);
            if let Some(ref aid) = loc.address_id {
                addr_ids.push(aid.clone());
            }
        }

        let name_conflicts = StockLocationRepository::find_active_name_conflicts(
            store,
            &ctx.shop_id,
            &lower_names,
            &HashSet::new(),
        )
        .await?;
        if let Some(first) = name_conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!("Cannot restore location; active location named '{first}' already exists"),
            });
        }
        let addr_conflicts = StockLocationRepository::find_address_binding_conflicts(
            store,
            &ctx.shop_id,
            &addr_ids,
            &HashSet::new(),
        )
        .await?;
        if let Some((owner_loc, aid)) = addr_conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!("Cannot restore; address '{aid}' is now bound to '{owner_loc}'"),
            });
        }

        let mut stmts = Vec::with_capacity(targets.len() * 4);
        let mut restored_ids = Vec::with_capacity(targets.len());
        for loc in targets {
            let prev_del = loc.deleted_at_ms.unwrap_or(now_ms);
            stmts.push(SqlStmt::new(
                "UPDATE stock_locations SET deleted_at_ms = NULL, is_default = 0, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NOT NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&loc.id).into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE stock_location_service_zones SET deleted_at_ms = NULL, updated_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&loc.id).into(), prev_del.into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE stock_location_fulfillment_sets SET deleted_at_ms = NULL WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms = ?",
                vec![(&ctx.shop_id).into(), (&loc.id).into(), prev_del.into()],
            ));
            if let Some(ref aid) = loc.address_id {
                stmts.push(SqlStmt::new(
                    "UPDATE stock_location_addresses SET deleted_at_ms = NULL, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), aid.into(), prev_del.into()],
                ));
            }
            restored_ids.push(loc.id);
        }

        StockLocationRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "stock_location.restored",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": restored_ids }),
            ),
            now_ms,
        )
        .await?;
        Ok(restored_ids)
    }

    pub async fn delete_permanent_stock_location(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &LocationId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "stock_location", "purge")?;
        ensure_not_store_default(store, &ctx.shop_id, std::slice::from_ref(id)).await?;
        let loc = StockLocationRepository::find_by_id(store, &ctx.shop_id, id, true, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "stock_location".to_string(),
                id: id.to_string(),
            })?;
        if loc.is_default && loc.deleted_at_ms.is_none() {
            return Err(EngineError::Conflict {
                message: format!("Cannot purge active default stock location '{id}'"),
            });
        }

        let mut stmts = vec![
            SqlStmt::new(
                "DELETE FROM stock_location_service_zones WHERE shop_id = ? AND stock_location_id = ?",
                vec![(&ctx.shop_id).into(), id.into()],
            ),
            SqlStmt::new(
                "DELETE FROM stock_location_fulfillment_sets WHERE shop_id = ? AND stock_location_id = ?",
                vec![(&ctx.shop_id).into(), id.into()],
            ),
        ];
        if StockLocationRepository::table_exists(store, "sales_channel_stock_locations").await? {
            stmts.push(SqlStmt::new(
                "DELETE FROM sales_channel_stock_locations WHERE shop_id = ? AND stock_location_id = ?",
                vec![(&ctx.shop_id).into(), id.into()],
            ));
        }
        stmts.push(SqlStmt::new(
            "DELETE FROM stock_locations WHERE shop_id = ? AND id = ?",
            vec![(&ctx.shop_id).into(), id.into()],
        ));
        if let Some(ref aid) = loc.address_id {
            stmts.push(SqlStmt::new(
                "DELETE FROM stock_location_addresses WHERE shop_id = ? AND id = ? AND NOT EXISTS (SELECT 1 FROM stock_locations sl WHERE sl.shop_id = ? AND sl.address_id = ?)",
                vec![(&ctx.shop_id).into(), aid.into(), (&ctx.shop_id).into(), aid.into()],
            ));
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "stock_location.purged",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": id }),
            ),
            now_ms,
        )
        .await?;
        Ok(())
    }

    pub async fn link_fulfillment_sets(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        location_id: &LocationId,
        fulfillment_set_ids: &[UlidId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
        let clean = dedup_ulids(fulfillment_set_ids);
        if clean.is_empty() {
            return Ok(());
        }
        let _ = StockLocationRepository::find_by_id(store, &ctx.shop_id, location_id, false, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "stock_location".to_string(),
                id: location_id.to_string(),
            })?;
        let mut stmts = Vec::with_capacity(clean.len());
        for fs_id in &clean {
            let row_id = UlidId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO stock_location_fulfillment_sets (id, shop_id, stock_location_id, fulfillment_set_id, created_at_ms, deleted_at_ms)
                 SELECT ?, ?, ?, ?, ?, NULL WHERE NOT EXISTS (SELECT 1 FROM stock_location_fulfillment_sets WHERE shop_id = ? AND stock_location_id = ? AND fulfillment_set_id = ? AND deleted_at_ms IS NULL)",
                vec![
                    (&row_id).into(),
                    (&ctx.shop_id).into(),
                    location_id.into(),
                    fs_id.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    location_id.into(),
                    fs_id.into(),
                ],
            ));
        }
        StockLocationRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "stock_location.fulfillment_sets_linked",
                serde_json::json!({ "shop_id": ctx.shop_id, "location_id": location_id, "fulfillment_set_ids": clean }),
            ),
            now_ms,
        )
        .await
    }

    pub async fn unlink_fulfillment_sets(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        location_id: &LocationId,
        fulfillment_set_ids: &[UlidId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
        let clean = dedup_ulids(fulfillment_set_ids);
        if clean.is_empty() {
            return Ok(());
        }
        let mut stmts = Vec::new();
        for chunk in clean.chunks(LOOKUP_CHUNK_SIZE) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "UPDATE stock_location_fulfillment_sets SET deleted_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms IS NULL AND fulfillment_set_id IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 3);
            params.push(now_ms.into());
            params.push((&ctx.shop_id).into());
            params.push(location_id.into());
            for fs_id in chunk {
                params.push(fs_id.into());
            }
            stmts.push(SqlStmt::new(sql, params));
        }
        StockLocationRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "stock_location.fulfillment_sets_unlinked",
                serde_json::json!({ "shop_id": ctx.shop_id, "location_id": location_id, "fulfillment_set_ids": clean }),
            ),
            now_ms,
        )
        .await
    }
}

fn dedup_ulids(ids: &[UlidId]) -> Vec<UlidId> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if seen.insert(id.as_str().to_string()) {
            out.push(id.clone());
        }
    }
    out
}

async fn ensure_not_store_default(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    ids: &[LocationId],
) -> Result<(), EngineError> {
    if !StockLocationRepository::table_exists(store, "stores").await? {
        return Ok(());
    }
    let Some(row) = store
        .query_one_opt(
            "SELECT default_location_id FROM stores WHERE id = ? AND deleted_at_ms IS NULL",
            vec![shop_id.into()],
        )
        .await?
    else {
        return Ok(());
    };
    if let Some(def_loc) = row_opt_str(&row, "default_location_id")
        && ids.iter().any(|id| id.as_str() == def_loc)
    {
        return Err(EngineError::Conflict {
            message: format!(
                "Cannot delete shop default stock location '{def_loc}'; update Store.default_location_id first"
            ),
        });
    }
    Ok(())
}

async fn fetch_locations_by_ids(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    ids: &[LocationId],
    with_deleted: bool,
) -> Result<Vec<StockLocationDto>, EngineError> {
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(LOOKUP_CHUNK_SIZE) {
        let filter = StockLocationFilter {
            ids: chunk.to_vec(),
            with_deleted,
            include_address: false,
            take: Some(u32::try_from(chunk.len()).unwrap_or(50)),
            skip: 0,
            ..Default::default()
        };
        let (items, _) = StockLocationRepository::list_and_count_locations(
            store,
            shop_id,
            &filter,
            i64::from(MAX_PAGE_SIZE),
            0,
        )
        .await?;
        out.extend(items);
    }
    Ok(out)
}
