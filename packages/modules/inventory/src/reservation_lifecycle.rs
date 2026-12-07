//! Reservation updates, releases, order fulfillment stock commits, and bounded TTL expiry reaper.

use crate::inputs::UpdateReservationInput;
use crate::models::{ReservationItemDto, ReservationStatus, StockMovementKind};
use crate::queries::InventoryQueries;
use crate::repository::InventoryRepository;
use crate::validators::{
    actor_label_for_audit, merge_clean_metadata, normalize_optional_clean, validate_positive_qty,
    MAX_REAP_BATCH,
};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, InventoryItemId, InventoryLevelId, LocationId, OrderId, RequestContext,
    ReservationId, StockMovementId,
};
use storeos_mod_common::{
    commit_with_outbox, dedup_typed_ids, guard_write, row_i64, row_typed_id, OutboxMutation,
};

pub struct ReservationLifecycleService;

impl ReservationLifecycleService {
    pub async fn update_reservation(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateReservationInput,
        now_ms: i64,
    ) -> Result<ReservationItemDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "update_reservation")?;
        let cur = InventoryQueries::find_reservation_by_id(store, &ctx.shop_id, &req.id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "reservation_item".to_string(),
                id: req.id.to_string(),
            })?;
        if cur.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: "Reservation version changed concurrently".to_string(),
            });
        }
        if !cur.status.is_holding_stock() {
            return Err(EngineError::Conflict {
                message: format!("Reservation '{}' is '{}'", cur.id, cur.status.as_str()),
            });
        }
        let new_qty = match req.quantity {
            Some(q) => validate_positive_qty(q, "INVALID_RESERVE_QTY")?,
            None => cur.quantity,
        };
        let target_loc = req.location_id.unwrap_or_else(|| cur.location_id.clone());
        let new_backorder = req.allow_backorder.unwrap_or(cur.allow_backorder);
        let new_exp = match req.expires_at_ms {
            Some(ts) if ts > now_ms => ts,
            Some(_) => {
                return Err(EngineError::Validation {
                    code: "INVALID_RESERVE_TTL",
                    message: "expires_at_ms must be in the future".to_string(),
                });
            }
            None => cur.expires_at_ms,
        };
        let new_line = match req.line_item_id {
            Some(opt) => normalize_optional_clean(opt, "INVALID_LINE_ID", "Line item ID", 128)?,
            None => cur.line_item_id,
        };
        let new_desc = match req.description {
            Some(opt) => normalize_optional_clean(opt, "INVALID_DESC", "Description", 512)?,
            None => cur.description,
        };
        let (_new_meta, meta_json) = merge_clean_metadata(req.metadata, cur.metadata)?;

        let dest_level = InventoryRepository::find_level(
            store,
            &ctx.shop_id,
            &cur.inventory_item_id,
            &target_loc,
            false,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "inventory_level".to_string(),
            id: format!("{}:{target_loc}", cur.inventory_item_id),
        })?;

        let mut stmts = Vec::new();
        let mut check_dest_idx = None;
        if target_loc != cur.location_id {
            stmts.push(SqlStmt::new(
                "UPDATE inventory_levels SET reserved_quantity = MAX(0, reserved_quantity - ?), version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![
                    cur.quantity.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&cur.inventory_level_id).into(),
                ],
            ));
            let sql = if new_backorder {
                "UPDATE inventory_levels SET reserved_quantity = reserved_quantity + ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? RETURNING id"
            } else {
                "UPDATE inventory_levels SET reserved_quantity = reserved_quantity + ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND (stocked_quantity - reserved_quantity - unavailable_quantity) >= ? RETURNING id"
            };
            let mut params: Vec<SqlValue> = vec![
                new_qty.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&dest_level.id).into(),
                dest_level.version.into(),
            ];
            if !new_backorder {
                params.push(new_qty.into());
            }
            check_dest_idx = Some(stmts.len());
            stmts.push(SqlStmt::new(sql, params));
        } else {
            let delta = new_qty
                .checked_sub(cur.quantity)
                .ok_or(EngineError::MathOverflow)?;
            if delta > 0 {
                let sql = if new_backorder {
                    "UPDATE inventory_levels SET reserved_quantity = reserved_quantity + ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? RETURNING id"
                } else {
                    "UPDATE inventory_levels SET reserved_quantity = reserved_quantity + ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND (stocked_quantity - reserved_quantity - unavailable_quantity) >= ? RETURNING id"
                };
                let mut params: Vec<SqlValue> = vec![
                    delta.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&dest_level.id).into(),
                    dest_level.version.into(),
                ];
                if !new_backorder {
                    params.push(delta.into());
                }
                check_dest_idx = Some(stmts.len());
                stmts.push(SqlStmt::new(sql, params));
            } else if delta < 0 {
                let dec = delta.abs();
                stmts.push(SqlStmt::new(
                    "UPDATE inventory_levels SET reserved_quantity = MAX(0, reserved_quantity - ?), version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![
                        dec.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&dest_level.id).into(),
                    ],
                ));
            }
        }

        let res_upd_idx = stmts.len();
        stmts.push(SqlStmt::new(
            "UPDATE reservation_items SET inventory_level_id = ?, location_id = ?, line_item_id = ?, quantity = ?, allow_backorder = ?, description = ?, metadata_json = ?, expires_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND status IN ('ACTIVE', 'ALLOCATED') RETURNING id",
            vec![
                (&dest_level.id).into(),
                (&target_loc).into(),
                new_line.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                new_qty.into(),
                new_backorder.into(),
                new_desc.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                meta_json.into(),
                new_exp.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&cur.id).into(),
                req.expected_version.into(),
            ],
        ));

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "inventory.reservation.updated",
                serde_json::json!({
                    "reservation_id": cur.id.as_str(),
                    "quantity": new_qty
                }),
            ),
            now_ms,
        )
        .await?;

        if let Some(idx) = check_dest_idx
            && res
                .get(idx)
                .is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty())
        {
            return Err(EngineError::Conflict {
                message: "Insufficient stock or concurrent update while modifying reservation"
                    .to_string(),
            });
        }
        if res
            .get(res_upd_idx)
            .is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty())
        {
            return Err(EngineError::Conflict {
                message: "Reservation state changed concurrently".to_string(),
            });
        }
        InventoryQueries::find_reservation_by_id(store, &ctx.shop_id, &cur.id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "reservation_item".to_string(),
                id: cur.id.to_string(),
            })
    }

    /// Binds an existing cart reservation row to a newly placed `OrderId` cleanly.
    pub async fn attach_order_to_reservation(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        reservation_id: &ReservationId,
        expected_version: i64,
        order_id: &OrderId,
        now_ms: i64,
    ) -> Result<ReservationItemDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "update_reservation")?;
        let cur = InventoryQueries::find_reservation_by_id(store, &ctx.shop_id, reservation_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "reservation_item".to_string(),
                id: reservation_id.to_string(),
            })?;
        if cur.version != expected_version {
            return Err(EngineError::Conflict {
                message: "Reservation version changed concurrently".to_string(),
            });
        }
        if let Some(existing) = &cur.order_id
            && existing != order_id
        {
            return Err(EngineError::Conflict {
                message: "Reservation is already attached to another order".to_string(),
            });
        }
        let stmt = SqlStmt::new(
            "UPDATE reservation_items SET order_id = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? RETURNING id",
            vec![
                order_id.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                reservation_id.into(),
                expected_version.into(),
            ],
        );
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named(
                "inventory.reservation.order_attached",
                serde_json::json!({
                    "reservation_id": reservation_id.as_str(),
                    "order_id": order_id.as_str(),
                }),
            ),
            now_ms,
        )
        .await?;
        if res
            .first()
            .is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty())
        {
            return Err(EngineError::Conflict {
                message: "Concurrent update attaching order to reservation".to_string(),
            });
        }
        InventoryQueries::find_reservation_by_id(store, &ctx.shop_id, reservation_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "reservation_item".to_string(),
                id: reservation_id.to_string(),
            })
    }

    pub async fn release_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[ReservationId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        Self::transition_reservations(store, sink, ctx, ids, ReservationStatus::Released, now_ms)
            .await
    }

    pub async fn fulfill_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[ReservationId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        Self::transition_reservations(store, sink, ctx, ids, ReservationStatus::Fulfilled, now_ms)
            .await
    }

    pub async fn reap_expired_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        max_rows: usize,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "reap_expired")?;
        let capped = max_rows.clamp(1, MAX_REAP_BATCH) as i64;
        let res = store
            .query_all(
                "SELECT id FROM reservation_items WHERE shop_id = ? AND status = 'ACTIVE' AND expires_at_ms <= ? AND deleted_at_ms IS NULL ORDER BY expires_at_ms ASC LIMIT ?",
                vec![(&ctx.shop_id).into(), now_ms.into(), capped.into()],
            )
            .await?;
        let mut ids = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            ids.push(row_typed_id(row, "id")?);
        }
        Self::transition_reservations(store, sink, ctx, &ids, ReservationStatus::Expired, now_ms)
            .await
    }

    async fn transition_reservations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[ReservationId],
        target_status: ReservationStatus,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "transition_reservation")?;
        let unique = dedup_typed_ids(ids);
        if unique.is_empty() {
            return Ok(0);
        }

        let mut claim_stmts = Vec::with_capacity(unique.len());
        for id in &unique {
            claim_stmts.push(SqlStmt::new(
                "UPDATE reservation_items SET status = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND status IN ('ACTIVE', 'ALLOCATED') AND deleted_at_ms IS NULL RETURNING id, inventory_item_id, inventory_level_id, location_id, quantity",
                vec![
                    target_status.as_str().into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    id.into(),
                ],
            ));
        }
        let claim_res = store.exec_batch_atomic(claim_stmts).await?;
        let mut level_stmts = Vec::new();
        let mut transitioned = 0usize;

        let kind = match target_status {
            ReservationStatus::Fulfilled => StockMovementKind::Sale,
            ReservationStatus::Expired => StockMovementKind::ExpiredReap,
            _ => StockMovementKind::Release,
        };

        for r in &claim_res {
            let Some(row) = r.rows.first() else { continue };
            let rid: ReservationId = row_typed_id(row, "id")?;
            let item_id: InventoryItemId = row_typed_id(row, "inventory_item_id")?;
            let level_id: InventoryLevelId = row_typed_id(row, "inventory_level_id")?;
            let loc_id: LocationId = row_typed_id(row, "location_id")?;
            let qty = row_i64(row, "quantity")?;

            if target_status == ReservationStatus::Fulfilled {
                level_stmts.push(SqlStmt::new(
                    "UPDATE inventory_levels SET stocked_quantity = stocked_quantity - ?, reserved_quantity = MAX(0, reserved_quantity - ?), version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![qty.into(), qty.into(), now_ms.into(), (&ctx.shop_id).into(), (&level_id).into()],
                ));
                level_stmts.push(SqlStmt::new(
                    "INSERT INTO stock_movements (id, shop_id, inventory_item_id, inventory_level_id, location_id, reservation_id, movement_kind, quantity_delta, balance_after, actor_id, created_at_ms) SELECT ?, ?, ?, ?, ?, ?, ?, ?, stocked_quantity, ?, ? FROM inventory_levels WHERE shop_id = ? AND id = ?",
                    vec![
                        StockMovementId::new().as_str().into(),
                        (&ctx.shop_id).into(),
                        (&item_id).into(),
                        (&level_id).into(),
                        (&loc_id).into(),
                        (&rid).into(),
                        kind.as_str().into(),
                        (-qty).into(),
                        actor_label_for_audit(&ctx.actor).into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&level_id).into(),
                    ],
                ));
            } else {
                level_stmts.push(SqlStmt::new(
                    "UPDATE inventory_levels SET reserved_quantity = MAX(0, reserved_quantity - ?), version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![qty.into(), now_ms.into(), (&ctx.shop_id).into(), (&level_id).into()],
                ));
                level_stmts.push(SqlStmt::new(
                    "INSERT INTO stock_movements (id, shop_id, inventory_item_id, inventory_level_id, location_id, reservation_id, movement_kind, quantity_delta, balance_after, actor_id, created_at_ms) SELECT ?, ?, ?, ?, ?, ?, ?, ?, (stocked_quantity - reserved_quantity - unavailable_quantity), ?, ? FROM inventory_levels WHERE shop_id = ? AND id = ?",
                    vec![
                        StockMovementId::new().as_str().into(),
                        (&ctx.shop_id).into(),
                        (&item_id).into(),
                        (&level_id).into(),
                        (&loc_id).into(),
                        (&rid).into(),
                        kind.as_str().into(),
                        qty.into(),
                        actor_label_for_audit(&ctx.actor).into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&level_id).into(),
                    ],
                ));
            }
            transitioned = transitioned.saturating_add(1);
        }

        if transitioned > 0 {
            commit_with_outbox(
                store,
                sink,
                ctx,
                level_stmts,
                OutboxMutation::named(
                    match target_status {
                        ReservationStatus::Fulfilled => "inventory.reservations.fulfilled",
                        ReservationStatus::Expired => "inventory.reservations.expired",
                        _ => "inventory.reservations.released",
                    },
                    serde_json::json!({ "count": transitioned }),
                ),
                now_ms,
            )
            .await?;
        }
        Ok(transitioned)
    }
}
