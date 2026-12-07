//! Multi-location InventoryLevel CRUD, active-reservation delete guard, and availability lookups.

use crate::inputs::{
    BatchInventoryLevelsInput, CreateInventoryLevelInput, UpdateInventoryLevelInput,
};
use crate::models::InventoryLevelDto;
use crate::repository::InventoryRepository;
use crate::validators::{clean_metadata_map, merge_clean_metadata, validate_non_negative_qty};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, InventoryItemId, InventoryLevelId, LocationId, RequestContext,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, OutboxMutation,
};

fn guard_availability_read(ctx: &RequestContext) -> Result<(), EngineError> {
    let resource = if is_storefront_actor(&ctx.actor) {
        "store_storefront"
    } else {
        "inventory"
    };
    guard_read(ctx, &ctx.shop_id, resource, "read")
}

pub struct LevelsService;

impl LevelsService {
    pub async fn create_levels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateInventoryLevelInput>,
        now_ms: i64,
    ) -> Result<Vec<InventoryLevelDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "create_level")?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let loc_ids: Vec<LocationId> = inputs.iter().map(|i| i.location_id.clone()).collect();
        InventoryRepository::verify_locations_if_present(store, &ctx.shop_id, &loc_ids).await?;

        let mut stmts = Vec::with_capacity(inputs.len());
        let mut out = Vec::with_capacity(inputs.len());
        for req in inputs {
            let item = InventoryRepository::find_item_by_id(
                store,
                ctx,
                &req.inventory_item_id,
                false,
                false,
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: req.inventory_item_id.to_string(),
            })?;
            if InventoryRepository::find_level(
                store,
                &ctx.shop_id,
                &item.id,
                &req.location_id,
                false,
            )
            .await?
            .is_some()
            {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Inventory level already exists for item '{}' at location '{}'",
                        item.id, req.location_id
                    ),
                });
            }

            let stocked = validate_non_negative_qty(req.stocked_quantity, "INVALID_STOCKED_QTY")?;
            let incoming =
                validate_non_negative_qty(req.incoming_quantity, "INVALID_INCOMING_QTY")?;
            let unavailable =
                validate_non_negative_qty(req.unavailable_quantity, "INVALID_UNAVAILABLE_QTY")?;
            if unavailable > stocked {
                return Err(EngineError::Validation {
                    code: "INVALID_UNAVAILABLE_QTY",
                    message: "unavailable_quantity cannot exceed stocked_quantity".to_string(),
                });
            }
            let (meta, meta_json) = clean_metadata_map(req.metadata)?;

            let id = InventoryLevelId::new();
            let available = stocked.saturating_sub(unavailable);
            stmts.push(SqlStmt::new(
                "INSERT INTO inventory_levels (
                    id, shop_id, inventory_item_id, location_id, stocked_quantity,
                    reserved_quantity, incoming_quantity, unavailable_quantity,
                    allow_backorder_default, last_op_id, metadata_json, version,
                    created_at_ms, updated_at_ms, deleted_at_ms
                ) VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?, NULL, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    (&item.id).into(),
                    (&req.location_id).into(),
                    stocked.into(),
                    incoming.into(),
                    unavailable.into(),
                    req.allow_backorder_default.into(),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
            out.push(InventoryLevelDto {
                id,
                inventory_item_id: item.id,
                location_id: req.location_id,
                stocked_quantity: stocked,
                reserved_quantity: 0,
                incoming_quantity: incoming,
                unavailable_quantity: unavailable,
                available_quantity: available,
                allow_backorder_default: req.allow_backorder_default,
                metadata: meta,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            });
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "inventory.levels.created",
                serde_json::json!({ "count": out.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(out)
    }

    pub async fn update_level(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateInventoryLevelInput,
        now_ms: i64,
    ) -> Result<InventoryLevelDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "update_level")?;
        let cur = InventoryRepository::find_level(
            store,
            &ctx.shop_id,
            &req.inventory_item_id,
            &req.location_id,
            false,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "inventory_level".to_string(),
            id: format!("{}:{}", req.inventory_item_id, req.location_id),
        })?;
        if cur.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Inventory level version mismatch (expected {}, current {})",
                    req.expected_version, cur.version
                ),
            });
        }

        let next_stocked = match req.stocked_quantity {
            Some(q) => validate_non_negative_qty(q, "INVALID_STOCKED_QTY")?,
            None => cur.stocked_quantity,
        };
        let next_incoming = match req.incoming_quantity {
            Some(q) => validate_non_negative_qty(q, "INVALID_INCOMING_QTY")?,
            None => cur.incoming_quantity,
        };
        let next_unavail = match req.unavailable_quantity {
            Some(q) => validate_non_negative_qty(q, "INVALID_UNAVAILABLE_QTY")?,
            None => cur.unavailable_quantity,
        };
        if next_unavail > next_stocked {
            return Err(EngineError::Validation {
                code: "INVALID_UNAVAILABLE_QTY",
                message: "unavailable_quantity cannot exceed stocked_quantity".to_string(),
            });
        }
        let next_backorder = req
            .allow_backorder_default
            .unwrap_or(cur.allow_backorder_default);
        let (_next_meta, meta_json) = merge_clean_metadata(req.metadata, cur.metadata)?;

        let stmt = SqlStmt::new(
            "UPDATE inventory_levels SET
                stocked_quantity = ?, incoming_quantity = ?, unavailable_quantity = ?,
                allow_backorder_default = ?, metadata_json = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL RETURNING id",
            vec![
                next_stocked.into(),
                next_incoming.into(),
                next_unavail.into(),
                next_backorder.into(),
                meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&cur.id).into(),
                req.expected_version.into(),
            ],
        );
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named(
                "inventory.level.updated",
                serde_json::json!({ "inventory_level_id": cur.id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
            return Err(EngineError::Conflict {
                message: "Inventory level updated concurrently".to_string(),
            });
        }
        InventoryRepository::find_level(
            store,
            &ctx.shop_id,
            &req.inventory_item_id,
            &req.location_id,
            false,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "inventory_level".to_string(),
            id: cur.id.to_string(),
        })
    }

    pub async fn delete_level(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_id: &LocationId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "delete_level")?;
        let Some(cur) =
            InventoryRepository::find_level(store, &ctx.shop_id, item_id, location_id, false).await?
        else {
            return Ok(());
        };
        let holds = InventoryRepository::count_active_reservations_for_level(
            store,
            &ctx.shop_id,
            &cur.id,
        )
        .await?;
        if holds > 0 {
            return Err(EngineError::Conflict {
                message: format!(
                    "Cannot remove inventory level '{}' with {holds} active reservation(s)",
                    cur.id
                ),
            });
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE inventory_levels SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&cur.id).into()],
            )],
            OutboxMutation::named(
                "inventory.level.deleted",
                serde_json::json!({ "inventory_level_id": cur.id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Ok(())
    }

    pub async fn batch_levels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: BatchInventoryLevelsInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        if !req.create.is_empty() {
            Self::create_levels(store, sink, ctx, req.create, now_ms).await?;
        }
        for upd in req.update {
            Self::update_level(store, sink, ctx, upd, now_ms).await?;
        }
        for (iid, lid) in req.delete {
            Self::delete_level(store, sink, ctx, &iid, &lid, now_ms).await?;
        }
        Ok(())
    }

    pub async fn retrieve_available_quantity(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_ids: &[LocationId],
    ) -> Result<i64, EngineError> {
        guard_availability_read(ctx)?;
        if InventoryRepository::find_item_by_id(store, ctx, item_id, false, false)
            .await?
            .is_none()
        {
            return Err(EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: item_id.to_string(),
            });
        }
        let levels = InventoryRepository::list_levels_for_item_and_locations(
            store,
            &ctx.shop_id,
            item_id,
            location_ids,
        )
        .await?;
        Ok(levels.iter().map(|l| l.available_quantity).sum())
    }

    pub async fn retrieve_stocked_quantity(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_ids: &[LocationId],
    ) -> Result<i64, EngineError> {
        guard_read(ctx, &ctx.shop_id, "inventory", "read")?;
        let levels = InventoryRepository::list_levels_for_item_and_locations(
            store,
            &ctx.shop_id,
            item_id,
            location_ids,
        )
        .await?;
        Ok(levels.iter().map(|l| l.stocked_quantity).sum())
    }

    pub async fn retrieve_reserved_quantity(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_ids: &[LocationId],
    ) -> Result<i64, EngineError> {
        guard_read(ctx, &ctx.shop_id, "inventory", "read")?;
        let levels = InventoryRepository::list_levels_for_item_and_locations(
            store,
            &ctx.shop_id,
            item_id,
            location_ids,
        )
        .await?;
        Ok(levels.iter().map(|l| l.reserved_quantity).sum())
    }

    pub async fn confirm_inventory(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        item_id: &InventoryItemId,
        location_ids: &[LocationId],
        required_qty: i64,
    ) -> Result<bool, EngineError> {
        let req = validate_non_negative_qty(required_qty, "INVALID_REQUIRED_QTY")?;
        if req == 0 {
            return Ok(true);
        }
        let avail = Self::retrieve_available_quantity(store, ctx, item_id, location_ids).await?;
        Ok(avail >= req)
    }
}
