//! Checkout reservation creation, sorted LockCoordinator wrapping, idempotency, and batch rollback.

use crate::decoders::{decode_reservation_row, RESERVATION_SELECT_COLS};
use crate::inputs::CreateReservationInput;
use crate::models::{ReservationItemDto, ReservationStatus, StockMovementKind};
use crate::queries::InventoryQueries;
use crate::repository::InventoryRepository;
use crate::reservation_lifecycle::ReservationLifecycleService;
use crate::validators::{
    actor_label_for_audit, canonicalize_item_lock_keys, clean_metadata_map,
    normalize_optional_clean, validate_positive_qty, validate_reservation_expiry_ms,
};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, InventoryItemId, RequestContext, ReservationId, StockMovementId,
};
use storeos_locking::LockCoordinator;
use storeos_mod_common::{commit_with_outbox, guard_write, OutboxMutation};

pub struct ReservationsService;

impl ReservationsService {
    pub async fn reserve_stock_locked(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        coordinator: &LockCoordinator,
        ctx: &RequestContext,
        inputs: Vec<CreateReservationInput>,
        lock_ttl_secs: u64,
        now_ms: i64,
    ) -> Result<Vec<ReservationItemDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "reserve")?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let item_ids: Vec<InventoryItemId> =
            inputs.iter().map(|i| i.inventory_item_id.clone()).collect();
        let keys = canonicalize_item_lock_keys(&ctx.shop_id, &item_ids)?;
        coordinator
            .execute_with_keys(&keys, lock_ttl_secs, |_leases| async move {
                Self::reserve_stock_batch(store, sink, ctx, inputs, now_ms).await
            })
            .await
    }

    pub async fn reserve_stock_batch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateReservationInput>,
        now_ms: i64,
    ) -> Result<Vec<ReservationItemDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "reserve")?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let mut out = Vec::with_capacity(inputs.len());
        let mut newly_created: Vec<ReservationId> = Vec::new();
        for req in inputs {
            match Self::reserve_single(store, sink, ctx, req, now_ms).await {
                Ok((dto, is_new)) => {
                    if is_new {
                        newly_created.push(dto.id.clone());
                    }
                    out.push(dto);
                }
                Err(err) => {
                    if !newly_created.is_empty() {
                        let _ = ReservationLifecycleService::release_reservations(
                            store,
                            sink,
                            ctx,
                            &newly_created,
                            now_ms,
                        )
                        .await;
                    }
                    return Err(err);
                }
            }
        }
        Ok(out)
    }

    async fn reserve_single(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateReservationInput,
        now_ms: i64,
    ) -> Result<(ReservationItemDto, bool), EngineError> {
        let qty = validate_positive_qty(req.quantity, "INVALID_RESERVE_QTY")?;
        let expires_at_ms = validate_reservation_expiry_ms(now_ms, req.ttl_ms)?;
        let idem_key =
            normalize_optional_clean(req.idempotency_key, "INVALID_IDEM_KEY", "Idempotency key", 128)?;

        if let Some(ref key) = idem_key {
            let sql = format!(
                "SELECT {RESERVATION_SELECT_COLS} FROM reservation_items WHERE shop_id = ? AND idempotency_key = ? AND deleted_at_ms IS NULL"
            );
            if let Some(row) = store
                .query_one_opt(&sql, vec![(&ctx.shop_id).into(), key.as_str().into()])
                .await?
            {
                let existing = decode_reservation_row(&row)?;
                if existing.inventory_item_id == req.inventory_item_id
                    && existing.location_id == req.location_id
                    && existing.quantity == qty
                    && existing.order_id == req.order_id
                    && existing.cart_id == req.cart_id
                {
                    return Ok((existing, false));
                }
                return Err(EngineError::Conflict {
                    message: format!(
                        "Idempotency key '{key}' already bound to different reservation payload"
                    ),
                });
            }
        }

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
        let level = InventoryRepository::find_level(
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

        let expected_v = req.expected_version.unwrap_or(level.version);
        if level.version != expected_v {
            return Err(EngineError::Conflict {
                message: format!(
                    "Inventory level version changed (expected {expected_v}, current {})",
                    level.version
                ),
            });
        }
        let effective_backorder = req.allow_backorder || level.allow_backorder_default;
        if !effective_backorder && level.available_quantity < qty {
            return Err(EngineError::Conflict {
                message: format!(
                    "Insufficient available stock for item '{}' at location '{}' (available={}, requested={qty})",
                    item.id, req.location_id, level.available_quantity
                ),
            });
        }

        let desc = normalize_optional_clean(req.description, "INVALID_DESC", "Description", 512)?;
        let ext_id =
            normalize_optional_clean(req.external_id, "INVALID_EXTERNAL_ID", "External ID", 128)?;
        let line_id =
            normalize_optional_clean(req.line_item_id, "INVALID_LINE_ID", "Line item ID", 128)?;
        let (_meta, meta_json) = clean_metadata_map(req.metadata)?;

        let reservation_id = ReservationId::new();
        let status = if req.is_allocated {
            ReservationStatus::Allocated
        } else {
            ReservationStatus::Active
        };
        let move_kind = if req.is_allocated {
            StockMovementKind::Allocation
        } else {
            StockMovementKind::Reservation
        };

        let update_sql = if effective_backorder {
            "UPDATE inventory_levels SET reserved_quantity = reserved_quantity + ?, last_op_id = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL RETURNING id"
        } else {
            "UPDATE inventory_levels SET reserved_quantity = reserved_quantity + ?, last_op_id = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL AND (stocked_quantity - reserved_quantity - unavailable_quantity) >= ? RETURNING id"
        };
        let mut up_params: Vec<SqlValue> = vec![
            qty.into(),
            (&reservation_id).into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&level.id).into(),
            expected_v.into(),
        ];
        if !effective_backorder {
            up_params.push(qty.into());
        }

        // SELECT ... WHERE last_op_id = reservation_id prevents phantom rows on SQLite OCC miss.
        let insert_res_stmt = SqlStmt::new(
            "INSERT INTO reservation_items (
                id, shop_id, inventory_item_id, inventory_level_id, location_id,
                order_id, cart_id, line_item_id, idempotency_key, quantity, allow_backorder,
                status, description, external_id, created_by, metadata_json,
                expires_at_ms, version, created_at_ms, updated_at_ms, deleted_at_ms
             ) SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL
               FROM inventory_levels WHERE shop_id = ? AND id = ? AND last_op_id = ?",
            vec![
                (&reservation_id).into(),
                (&ctx.shop_id).into(),
                (&req.inventory_item_id).into(),
                (&level.id).into(),
                (&req.location_id).into(),
                req.order_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                req.cart_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                line_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                idem_key.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                qty.into(),
                effective_backorder.into(),
                status.as_str().into(),
                desc.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                ext_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                actor_label_for_audit(&ctx.actor).into(),
                meta_json.into(),
                expires_at_ms.into(),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&level.id).into(),
                (&reservation_id).into(),
            ],
        );

        let move_stmt = SqlStmt::new(
            "INSERT INTO stock_movements (
                id, shop_id, inventory_item_id, inventory_level_id, location_id,
                lot_id, reservation_id, movement_kind, quantity_delta, balance_after,
                reference_id, actor_id, reason, created_at_ms
             ) SELECT ?, ?, ?, ?, ?, NULL, ?, ?, ?, (stocked_quantity - reserved_quantity - unavailable_quantity), ?, ?, ?, ?
               FROM inventory_levels WHERE shop_id = ? AND id = ? AND last_op_id = ?",
            vec![
                StockMovementId::new().as_str().into(),
                (&ctx.shop_id).into(),
                (&req.inventory_item_id).into(),
                (&level.id).into(),
                (&req.location_id).into(),
                (&reservation_id).into(),
                move_kind.as_str().into(),
                (-qty).into(),
                req.order_id
                    .as_ref()
                    .map(|o| o.as_str().to_string())
                    .or_else(|| req.cart_id.as_ref().map(|c| c.as_str().to_string()))
                    .map(Into::into)
                    .unwrap_or(SqlValue::Null),
                actor_label_for_audit(&ctx.actor).into(),
                desc.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&level.id).into(),
                (&reservation_id).into(),
            ],
        );

        let reserved_ev = req.order_id.clone().map(|oid| DomainEvent::InventoryReserved {
            shop_id: ctx.shop_id.clone(),
            reservation_id: reservation_id.clone(),
            order_id: oid,
        });

        let mut outbox = OutboxMutation::named(
            "inventory.reservation.created",
            serde_json::json!({
                "reservation_id": reservation_id.as_str(),
                "inventory_item_id": req.inventory_item_id.as_str(),
                "quantity": qty
            }),
        );
        if let Some(ev) = reserved_ev {
            outbox = outbox.with_event(ev);
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(update_sql, up_params), insert_res_stmt, move_stmt],
            outbox,
            now_ms,
        )
        .await?;

        if res.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
            return Err(EngineError::Conflict {
                message: "Insufficient stock or concurrent inventory modification".to_string(),
            });
        }

        let remaining = level.available_quantity.saturating_sub(qty);
        if item.low_stock_threshold > 0
            && remaining <= item.low_stock_threshold
            && let Some(variant_id) = item.variant_id
        {
            let _ = commit_with_outbox(
                store,
                sink,
                ctx,
                Vec::new(),
                OutboxMutation::named(
                    "inventory.level.low_stock",
                    serde_json::json!({
                        "inventory_item_id": item.id.as_str(),
                        "qty_remaining": remaining
                    }),
                )
                .with_event(DomainEvent::StockLow {
                    shop_id: ctx.shop_id.clone(),
                    variant_id,
                    qty_remaining: remaining,
                }),
                now_ms,
            )
            .await?;
        }

        let dto = InventoryQueries::find_reservation_by_id(store, &ctx.shop_id, &reservation_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "reservation_item".to_string(),
                id: reservation_id.to_string(),
            })?;
        Ok((dto, true))
    }
}
