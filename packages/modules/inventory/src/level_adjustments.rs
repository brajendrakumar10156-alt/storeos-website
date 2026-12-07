//! Atomic OCC stock adjustments, low-stock threshold alerts, and inter-location transfers.

use crate::decoders::decode_level_row;
use crate::inputs::{AdjustInventoryInput, TransferStockInput};
use crate::models::{InventoryLevelDto, StockMovementKind};
use crate::repository::InventoryRepository;
use crate::validators::{actor_label_for_audit, validate_non_zero_delta, validate_positive_qty};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, InventoryLevelId, RequestContext, StockMovementId};
use storeos_mod_common::{commit_with_outbox, guard_write, OutboxMutation};

pub struct LevelAdjustmentsService;

impl LevelAdjustmentsService {
    pub async fn adjust_inventory(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AdjustInventoryInput,
        now_ms: i64,
    ) -> Result<InventoryLevelDto, EngineError> {
        Self::adjust_inventory_with_kind(store, sink, ctx, req, StockMovementKind::Adjustment, now_ms)
            .await
    }

    pub async fn restock_returned_inventory(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AdjustInventoryInput,
        now_ms: i64,
    ) -> Result<InventoryLevelDto, EngineError> {
        Self::adjust_inventory_with_kind(
            store,
            sink,
            ctx,
            req,
            StockMovementKind::RestockReturn,
            now_ms,
        )
        .await
    }

    async fn adjust_inventory_with_kind(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AdjustInventoryInput,
        movement_kind: StockMovementKind,
        now_ms: i64,
    ) -> Result<InventoryLevelDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "adjust")?;
        let delta = validate_non_zero_delta(req.delta)?;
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
        let expected_v = req.expected_version.unwrap_or(cur.version);
        if cur.version != expected_v {
            return Err(EngineError::Conflict {
                message: format!(
                    "OCC conflict on level '{}' (expected {}, actual {})",
                    cur.id, expected_v, cur.version
                ),
            });
        }
        let next_stocked = cur
            .stocked_quantity
            .checked_add(delta)
            .ok_or(EngineError::MathOverflow)?;
        if !req.force_allow_negative && next_stocked < 0 {
            return Err(EngineError::Conflict {
                message: "Stocked quantity cannot fall below 0 without force_allow_negative"
                    .to_string(),
            });
        }
        let next_available = next_stocked
            .checked_sub(cur.reserved_quantity)
            .and_then(|v| v.checked_sub(cur.unavailable_quantity))
            .ok_or(EngineError::MathOverflow)?;
        if !req.force_allow_negative && delta < 0 && next_available < 0 {
            return Err(EngineError::Conflict {
                message: "Cannot reduce stock below reserved + unavailable commitments".to_string(),
            });
        }

        let op_id = StockMovementId::new();
        let update_sql = if req.force_allow_negative {
            "UPDATE inventory_levels SET stocked_quantity = stocked_quantity + ?, last_op_id = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL RETURNING id, inventory_item_id, location_id, stocked_quantity, reserved_quantity, incoming_quantity, unavailable_quantity, allow_backorder_default, metadata_json, version, created_at_ms, updated_at_ms"
        } else {
            "UPDATE inventory_levels SET stocked_quantity = stocked_quantity + ?, last_op_id = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL AND (stocked_quantity + ?) >= (reserved_quantity + unavailable_quantity) RETURNING id, inventory_item_id, location_id, stocked_quantity, reserved_quantity, incoming_quantity, unavailable_quantity, allow_backorder_default, metadata_json, version, created_at_ms, updated_at_ms"
        };
        let mut up_params: Vec<SqlValue> = vec![
            delta.into(),
            (&op_id).into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&cur.id).into(),
            expected_v.into(),
        ];
        if !req.force_allow_negative {
            up_params.push(delta.into());
        }

        let move_stmt = SqlStmt::new(
            "INSERT INTO stock_movements (id, shop_id, inventory_item_id, inventory_level_id, location_id, lot_id, reservation_id, movement_kind, quantity_delta, balance_after, reference_id, actor_id, reason, created_at_ms)
             SELECT ?, ?, ?, ?, ?, NULL, NULL, ?, ?, stocked_quantity, ?, ?, ?, ?
             FROM inventory_levels WHERE shop_id = ? AND id = ? AND last_op_id = ?",
            vec![
                (&op_id).into(),
                (&ctx.shop_id).into(),
                (&req.inventory_item_id).into(),
                (&cur.id).into(),
                (&req.location_id).into(),
                movement_kind.as_str().into(),
                delta.into(),
                req.reference_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                actor_label_for_audit(&ctx.actor).into(),
                req.reason.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&cur.id).into(),
                (&op_id).into(),
            ],
        );

        let domain_ev = if item.low_stock_threshold > 0
            && next_available <= item.low_stock_threshold
            && delta < 0
        {
            item.variant_id.clone().map(|variant_id| DomainEvent::StockLow {
                shop_id: ctx.shop_id.clone(),
                variant_id,
                qty_remaining: next_available,
            })
        } else {
            None
        };

        let mut outbox = OutboxMutation::named(
            "inventory.level.adjusted",
            serde_json::json!({
                "inventory_level_id": cur.id.as_str(),
                "delta": delta,
                "balance_after": next_stocked
            }),
        );
        if let Some(ev) = domain_ev {
            outbox = outbox.with_event(ev);
        }
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(update_sql, up_params), move_stmt],
            outbox,
            now_ms,
        )
        .await?;

        let first = res.first().ok_or_else(|| EngineError::Conflict {
            message: "No inventory adjustment result returned".to_string(),
        })?;
        if first.rows_affected == 0 && first.rows.is_empty() {
            return Err(EngineError::Conflict {
                message: "Concurrent stock modification or insufficient available stock"
                    .to_string(),
            });
        }
        match first.rows.first() {
            Some(r) => decode_level_row(r),
            None => InventoryRepository::find_level(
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
            }),
        }
    }

    pub async fn transfer_stock(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: TransferStockInput,
        now_ms: i64,
    ) -> Result<(InventoryLevelDto, InventoryLevelDto), EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "transfer")?;
        if req.from_location_id == req.to_location_id {
            return Err(EngineError::Validation {
                code: "SAME_TRANSFER_LOCATION",
                message: "Source and destination locations must differ".to_string(),
            });
        }
        let qty = validate_positive_qty(req.quantity, "INVALID_TRANSFER_QTY")?;
        InventoryRepository::verify_locations_if_present(
            store,
            &ctx.shop_id,
            &[req.from_location_id.clone(), req.to_location_id.clone()],
        )
        .await?;

        let from = InventoryRepository::find_level(
            store,
            &ctx.shop_id,
            &req.inventory_item_id,
            &req.from_location_id,
            false,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "inventory_level".to_string(),
            id: format!("{}:{}", req.inventory_item_id, req.from_location_id),
        })?;
        if from.version != req.from_expected_version {
            return Err(EngineError::Conflict {
                message: "Source inventory level version changed concurrently".to_string(),
            });
        }
        if from.available_quantity < qty {
            return Err(EngineError::Conflict {
                message: format!(
                    "Insufficient available stock at source location '{}' (available={}, requested={qty})",
                    req.from_location_id, from.available_quantity
                ),
            });
        }

        let op_id = StockMovementId::new();
        let dest_existing = InventoryRepository::find_level(
            store,
            &ctx.shop_id,
            &req.inventory_item_id,
            &req.to_location_id,
            false,
        )
        .await?;
        let dest_id = dest_existing
            .as_ref()
            .map(|l| l.id.clone())
            .unwrap_or_else(InventoryLevelId::new);

        let mut stmts = vec![SqlStmt::new(
            "UPDATE inventory_levels SET stocked_quantity = stocked_quantity - ?, last_op_id = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL AND (stocked_quantity - reserved_quantity - unavailable_quantity) >= ? RETURNING id",
            vec![
                qty.into(),
                (&op_id).into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&from.id).into(),
                req.from_expected_version.into(),
                qty.into(),
            ],
        )];

        if dest_existing.is_some() {
            stmts.push(SqlStmt::new(
                "UPDATE inventory_levels SET stocked_quantity = stocked_quantity + ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND EXISTS (SELECT 1 FROM inventory_levels WHERE shop_id = ? AND id = ? AND last_op_id = ?)",
                vec![
                    qty.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&dest_id).into(),
                    (&ctx.shop_id).into(),
                    (&from.id).into(),
                    (&op_id).into(),
                ],
            ));
        } else {
            stmts.push(SqlStmt::new(
                "INSERT INTO inventory_levels (id, shop_id, inventory_item_id, location_id, stocked_quantity, reserved_quantity, incoming_quantity, unavailable_quantity, allow_backorder_default, last_op_id, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 SELECT ?, ?, ?, ?, ?, 0, 0, 0, 0, ?, '{}', 1, ?, ?, NULL FROM inventory_levels WHERE shop_id = ? AND id = ? AND last_op_id = ?",
                vec![
                    (&dest_id).into(),
                    (&ctx.shop_id).into(),
                    (&req.inventory_item_id).into(),
                    (&req.to_location_id).into(),
                    qty.into(),
                    (&op_id).into(),
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&from.id).into(),
                    (&op_id).into(),
                ],
            ));
        }

        stmts.push(SqlStmt::new(
            "INSERT INTO stock_movements (id, shop_id, inventory_item_id, inventory_level_id, location_id, movement_kind, quantity_delta, balance_after, reason, created_at_ms)
             SELECT ?, ?, ?, ?, ?, ?, ?, stocked_quantity, ?, ? FROM inventory_levels WHERE shop_id = ? AND id = ? AND last_op_id = ?",
            vec![
                StockMovementId::new().as_str().into(),
                (&ctx.shop_id).into(),
                (&req.inventory_item_id).into(),
                (&from.id).into(),
                (&req.from_location_id).into(),
                StockMovementKind::TransferOut.as_str().into(),
                (-qty).into(),
                req.reason.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&from.id).into(),
                (&op_id).into(),
            ],
        ));
        stmts.push(SqlStmt::new(
            "INSERT INTO stock_movements (id, shop_id, inventory_item_id, inventory_level_id, location_id, movement_kind, quantity_delta, balance_after, reason, created_at_ms)
             SELECT ?, ?, ?, ?, ?, ?, ?, stocked_quantity, ?, ? FROM inventory_levels
             WHERE shop_id = ? AND id = ?
               AND EXISTS (SELECT 1 FROM inventory_levels WHERE shop_id = ? AND id = ? AND last_op_id = ?)",
            vec![
                StockMovementId::new().as_str().into(),
                (&ctx.shop_id).into(),
                (&req.inventory_item_id).into(),
                (&dest_id).into(),
                (&req.to_location_id).into(),
                StockMovementKind::TransferIn.as_str().into(),
                qty.into(),
                req.reason.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&dest_id).into(),
                (&ctx.shop_id).into(),
                (&from.id).into(),
                (&op_id).into(),
            ],
        ));

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "inventory.stock.transferred",
                serde_json::json!({
                    "inventory_item_id": req.inventory_item_id.as_str(),
                    "from_location_id": req.from_location_id.as_str(),
                    "to_location_id": req.to_location_id.as_str(),
                    "quantity": qty
                }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
            return Err(EngineError::Conflict {
                message: "Source stock depleted or version changed concurrently".to_string(),
            });
        }

        let updated_from = InventoryRepository::find_level(
            store,
            &ctx.shop_id,
            &req.inventory_item_id,
            &req.from_location_id,
            false,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "inventory_level".to_string(),
            id: from.id.to_string(),
        })?;
        let updated_to = InventoryRepository::find_level(
            store,
            &ctx.shop_id,
            &req.inventory_item_id,
            &req.to_location_id,
            false,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "inventory_level".to_string(),
            id: dest_id.to_string(),
        })?;
        Ok((updated_from, updated_to))
    }
}
