//! FEFO expiry lot allocation (first-expired first-out) and dropship supplier unit economics.

use crate::decoders::decode_lot_row;
use crate::inputs::{DeductFefoInput, RegisterDropshipSupplierInput, RegisterLotInput};
use crate::models::{
    DropshipMarginVerdict, FefoAllocationRecord, FefoDeductResult, InventoryLotDto,
    StockMovementKind,
};
use crate::queries::InventoryQueries;
use crate::repository::InventoryRepository;
use crate::validators::{
    actor_label_for_audit, compute_dropship_margin, validate_dropship_supplier,
    validate_non_negative_qty, validate_positive_qty,
};
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    DropshipSupplierId, EngineError, InventoryLevelId, InventoryLotId, LocationId, Paise,
    RequestContext, StockMovementId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, require_non_empty, validate_non_negative_paise, OutboxMutation,
};

pub struct LotsAndDropshipService;

impl LotsAndDropshipService {
    pub async fn register_lot(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: RegisterLotInput,
        now_ms: i64,
    ) -> Result<InventoryLotDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "register_lot")?;
        let code = require_non_empty(&req.lot_code, "INVALID_LOT_CODE", "Lot code", 64)?;
        let qty = validate_positive_qty(req.qty_available, "INVALID_LOT_QTY")?;
        let cost = match req.cost_per_unit_minor {
            Some(c) => Paise(validate_non_negative_paise(c, "INVALID_LOT_COST")?),
            None => Paise(0),
        };
        if let (Some(mfg), Some(exp)) = (req.manufactured_at_ms, req.expires_at_ms)
            && exp <= mfg
        {
            return Err(EngineError::Validation {
                code: "INVALID_LOT_EXPIRY",
                message: "Lot expires_at_ms must be after manufactured_at_ms".to_string(),
            });
        }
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

        let existing = store
            .query_one_opt(
                "SELECT id FROM inventory_lots WHERE shop_id = ? AND inventory_level_id = ? AND lot_code = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), (&level.id).into(), code.as_str().into()],
            )
            .await?;
        if existing.is_some() {
            return Err(EngineError::Conflict {
                message: format!("Lot '{code}' already registered on this level"),
            });
        }

        let lot_id = InventoryLotId::new();
        let stmts = vec![
            SqlStmt::new(
                "INSERT INTO inventory_lots (id, shop_id, inventory_level_id, inventory_item_id, location_id, lot_code, qty_available, cost_per_unit_minor, manufactured_at_ms, expires_at_ms, is_quarantined, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 1, ?, ?, NULL)",
                vec![
                    (&lot_id).into(),
                    (&ctx.shop_id).into(),
                    (&level.id).into(),
                    (&req.inventory_item_id).into(),
                    (&req.location_id).into(),
                    code.as_str().into(),
                    qty.into(),
                    cost.0.into(),
                    req.manufactured_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    req.expires_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE inventory_levels SET stocked_quantity = stocked_quantity + ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![qty.into(), now_ms.into(), (&ctx.shop_id).into(), (&level.id).into()],
            ),
            SqlStmt::new(
                "INSERT INTO stock_movements (id, shop_id, inventory_item_id, inventory_level_id, location_id, lot_id, movement_kind, quantity_delta, balance_after, reference_id, actor_id, reason, created_at_ms)
                 SELECT ?, ?, ?, ?, ?, ?, ?, ?, stocked_quantity, ?, ?, ?, ? FROM inventory_levels WHERE shop_id = ? AND id = ?",
                vec![
                    StockMovementId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    (&req.inventory_item_id).into(),
                    (&level.id).into(),
                    (&req.location_id).into(),
                    (&lot_id).into(),
                    StockMovementKind::Adjustment.as_str().into(),
                    qty.into(),
                    code.as_str().into(),
                    actor_label_for_audit(&ctx.actor).into(),
                    "FEFO lot intake".into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&level.id).into(),
                ],
            ),
        ];

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "inventory.lot.registered",
                serde_json::json!({ "lot_id": lot_id.as_str(), "qty": qty }),
            ),
            now_ms,
        )
        .await?;

        let row = store
            .query_one_opt(
                "SELECT id, inventory_level_id, inventory_item_id, location_id, lot_code, qty_available, cost_per_unit_minor, manufactured_at_ms, expires_at_ms, is_quarantined, version, created_at_ms FROM inventory_lots WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&lot_id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "inventory_lot".to_string(),
                id: lot_id.to_string(),
            })?;
        decode_lot_row(&row, true)
    }

    pub async fn set_lot_quarantine(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        lot_id: &InventoryLotId,
        quarantined: bool,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "quarantine_lot")?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE inventory_lots SET is_quarantined = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL RETURNING id",
                vec![quarantined.into(), now_ms.into(), (&ctx.shop_id).into(), lot_id.into()],
            )],
            OutboxMutation::named(
                "inventory.lot.quarantine_updated",
                serde_json::json!({ "lot_id": lot_id.as_str(), "quarantined": quarantined }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
            return Err(EngineError::NotFound {
                entity: "inventory_lot".to_string(),
                id: lot_id.to_string(),
            });
        }
        Ok(())
    }

    /// Deducts non-expired, unquarantined stock strictly earliest-expiry-first (`expires_at_ms > now_ms`).
    pub async fn deduct_fefo(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: DeductFefoInput,
        now_ms: i64,
    ) -> Result<FefoDeductResult, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "deduct_fefo")?;
        let want = validate_positive_qty(req.quantity, "INVALID_DEDUCT_QTY")?;
        let lots = InventoryQueries::list_lots(
            store,
            ctx,
            &req.inventory_item_id,
            req.location_id.as_ref(),
            now_ms,
            false,
        )
        .await?;

        let mut remaining = want;
        let mut allocations = Vec::new();
        let mut stmts = Vec::new();
        let mut level_totals: BTreeMap<String, (InventoryLevelId, LocationId, i64)> =
            BTreeMap::new();

        for lot in lots {
            if remaining == 0 {
                break;
            }
            let take = remaining.min(validate_non_negative_qty(lot.qty_available, "INVALID_LOT")?);
            if take == 0 {
                continue;
            }
            stmts.push(SqlStmt::new(
                "UPDATE inventory_lots SET qty_available = qty_available - ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND is_quarantined = 0 AND qty_available >= ? AND (expires_at_ms IS NULL OR expires_at_ms > ?) RETURNING id",
                vec![
                    take.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&lot.id).into(),
                    lot.version.into(),
                    take.into(),
                    now_ms.into(),
                ],
            ));
            let entry = level_totals
                .entry(lot.inventory_level_id.as_str().to_string())
                .or_insert_with(|| (lot.inventory_level_id.clone(), lot.location_id.clone(), 0));
            entry.2 = entry.2.checked_add(take).ok_or(EngineError::MathOverflow)?;
            allocations.push(FefoAllocationRecord {
                lot_id: lot.id,
                location_id: lot.location_id,
                lot_code: lot.lot_code,
                deducted_qty: take,
                expires_at_ms: lot.expires_at_ms,
            });
            remaining = remaining.saturating_sub(take);
        }

        if remaining > 0 {
            return Err(EngineError::Conflict {
                message: format!(
                    "Insufficient non-expired unquarantined FEFO stock (short by {remaining} units)"
                ),
            });
        }

        let lot_stmt_cnt = stmts.len();
        let targets: Vec<(InventoryLevelId, LocationId, i64)> =
            level_totals.into_values().collect();
        for (lvl_id, loc_id, qty) in &targets {
            stmts.push(SqlStmt::new(
                "UPDATE inventory_levels SET stocked_quantity = stocked_quantity - ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND stocked_quantity >= ?",
                vec![(*qty).into(), now_ms.into(), (&ctx.shop_id).into(), lvl_id.into(), (*qty).into()],
            ));
            stmts.push(SqlStmt::new(
                "INSERT INTO stock_movements (id, shop_id, inventory_item_id, inventory_level_id, location_id, movement_kind, quantity_delta, balance_after, reference_id, actor_id, created_at_ms) SELECT ?, ?, ?, ?, ?, ?, ?, stocked_quantity, ?, ?, ? FROM inventory_levels WHERE shop_id = ? AND id = ?",
                vec![
                    StockMovementId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    (&req.inventory_item_id).into(),
                    lvl_id.into(),
                    loc_id.into(),
                    StockMovementKind::FefoDeduct.as_str().into(),
                    (-*qty).into(),
                    req.reference_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    actor_label_for_audit(&ctx.actor).into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    lvl_id.into(),
                ],
            ));
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "inventory.fefo.deducted",
                serde_json::json!({
                    "inventory_item_id": req.inventory_item_id.as_str(),
                    "quantity": want
                }),
            ),
            now_ms,
        )
        .await?;

        let depleted = res
            .iter()
            .take(lot_stmt_cnt)
            .any(|r| r.rows_affected == 0 && r.rows.is_empty());
        if depleted {
            let mut rollback = Vec::new();
            for (i, alloc) in allocations.iter().enumerate() {
                if res.get(i).is_some_and(|r| r.rows_affected > 0 || !r.rows.is_empty()) {
                    rollback.push(SqlStmt::new(
                        "UPDATE inventory_lots SET qty_available = qty_available + ?, version = version + 1 WHERE shop_id = ? AND id = ?",
                        vec![alloc.deducted_qty.into(), (&ctx.shop_id).into(), (&alloc.lot_id).into()],
                    ));
                }
            }
            for (idx, (lvl_id, _, qty)) in targets.iter().enumerate() {
                if res
                    .get(lot_stmt_cnt + idx * 2)
                    .is_some_and(|r| r.rows_affected > 0 || !r.rows.is_empty())
                {
                    rollback.push(SqlStmt::new(
                        "UPDATE inventory_levels SET stocked_quantity = stocked_quantity + ?, version = version + 1 WHERE shop_id = ? AND id = ?",
                        vec![(*qty).into(), (&ctx.shop_id).into(), lvl_id.into()],
                    ));
                }
            }
            if !rollback.is_empty() {
                let _ = store.exec_batch_atomic(rollback).await;
            }
            return Err(EngineError::Conflict {
                message: "Concurrent FEFO lot depletion; retry deduction".to_string(),
            });
        }

        Ok(FefoDeductResult {
            inventory_item_id: req.inventory_item_id,
            total_deducted: want,
            allocations,
        })
    }

    pub async fn register_dropship_supplier(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: RegisterDropshipSupplierInput,
        now_ms: i64,
    ) -> Result<DropshipSupplierId, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "register_supplier")?;
        let name = validate_dropship_supplier(&req)?;
        let id = DropshipSupplierId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO dropship_suppliers (id, shop_id, name, supplier_mode, on_time_rate_bps, cancellation_rate_bps, dissatisfaction_rate_bps, rto_rate_bps, auto_confirm_orders, is_active, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, '{}', 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    name.into(),
                    req.supplier_mode.as_str().into(),
                    i64::from(req.on_time_rate_bps).into(),
                    i64::from(req.cancellation_rate_bps).into(),
                    i64::from(req.dissatisfaction_rate_bps).into(),
                    i64::from(req.rto_rate_bps).into(),
                    req.auto_confirm_orders.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "inventory.supplier.registered",
                serde_json::json!({ "dropship_supplier_id": id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Ok(id)
    }

    pub fn evaluate_dropship_margin(
        supplier_cost: Paise,
        selling_price: Paise,
        estimated_ad_cpa: Paise,
        estimated_rto_shipping: Paise,
    ) -> Result<DropshipMarginVerdict, EngineError> {
        compute_dropship_margin(
            supplier_cost,
            selling_price,
            estimated_ad_cpa,
            estimated_rto_shipping,
        )
    }
}
