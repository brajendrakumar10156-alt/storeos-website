//! Order lifecycle controls: B2B hold/approve, lock/invoicing/GST link,
//! Scan-to-Pack verification, and completion/archive transitions (`storeos-order`).

use crate::engine_fsm::{ensure_order_mutable, transition_order_status};
use crate::engine_totals::redecorate_order_totals;
use crate::errors::{conflict_err, val_err};
use crate::inputs::ScanToPackInput;
use crate::models::{HydratedOrderDto, OrderStatus};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_shared::{
    guard_order_write, require_hydrated_order, require_order_record, timeline_stmt,
};
use crate::validators::validate_scan_to_pack_inputs;
use serde_json::{json, Map};
use storeos_cart::decoders::opt_str_sql;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, GstInvoiceId, OrderId, RequestContext, UlidId};
use storeos_mod_common::{commit_with_outbox, require_non_empty, OutboxMutation};

pub struct OrderLifecycleService;

impl OrderLifecycleService {
    #[allow(clippy::too_many_arguments)]
    pub async fn approve_or_hold_b2b_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        approve: bool,
        reason: Option<String>,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let cur = require_order_record(store, &ctx.shop_id, order_id).await?;
        let target = if approve {
            OrderStatus::Confirmed
        } else {
            OrderStatus::OnHold
        };
        let next_st = transition_order_status(cur.status, target)?;
        let op_id = UlidId::new().to_string();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET status = ?, internal_note = COALESCE(?, internal_note), version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_st.to_string().into(),
                opt_str_sql(reason.as_deref()),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                order_id.into(),
                expected_version.into(),
            ],
        )];
        let [_, guard] = OrderRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            order_id,
            expected_version,
            &op_id,
            now_ms,
        );
        stmts.push(guard);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            order_id,
            ctx,
            if approve { "B2B_APPROVED" } else { "ORDER_ON_HOLD" },
            &format!("Order status updated to {next_st}"),
            Map::new(),
            now_ms,
        ));
        let mut mutation = OutboxMutation::named(
            "order.status_changed",
            json!({ "order_id": order_id, "status": next_st }),
        );
        mutation = mutation.with_event(DomainEvent::OrderUpdated {
            shop_id: ctx.shop_id.clone(),
            order_id: order_id.clone(),
            version: cur.version + 1,
        });
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }

    pub async fn set_order_locked(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        is_locked: bool,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let cur = require_order_record(store, &ctx.shop_id, order_id).await?;
        if cur.status.is_terminal() {
            return Err(conflict_err("Cannot toggle lock on terminal order"));
        }
        let op_id = UlidId::new().to_string();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET is_locked = ?, version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                is_locked.into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                order_id.into(),
                expected_version.into(),
            ],
        )];
        let [_, guard] = OrderRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            order_id,
            expected_version,
            &op_id,
            now_ms,
        );
        stmts.push(guard);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            order_id,
            ctx,
            if is_locked { "ORDER_LOCKED" } else { "ORDER_UNLOCKED" },
            if is_locked { "Order locked against mutations" } else { "Order unlocked" },
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.lock_toggled", json!({ "order_id": order_id, "is_locked": is_locked })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn close_invoicing_or_attach_invoice(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        invoice_id: Option<GstInvoiceId>,
        close_invoicing: bool,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let cur = require_order_record(store, &ctx.shop_id, order_id).await?;
        if cur.status.is_terminal() {
            return Err(conflict_err("Cannot attach GST invoice to terminal order"));
        }
        let op_id = UlidId::new().to_string();
        let next_inv = invoice_id.or(cur.invoice_id);
        let next_closed = cur.invoicing_closed || close_invoicing;
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET invoice_id = ?, invoicing_closed = ?, version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                opt_str_sql(next_inv.as_ref().map(|v| v.as_str())),
                next_closed.into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                order_id.into(),
                expected_version.into(),
            ],
        )];
        let [_, guard] = OrderRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            order_id,
            expected_version,
            &op_id,
            now_ms,
        );
        stmts.push(guard);
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.invoicing_updated", json!({ "order_id": order_id, "invoicing_closed": next_closed })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }

    pub async fn scan_to_pack_verify_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ScanToPackInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        let (_clean_bc, clean_photo) = validate_scan_to_pack_inputs(&input, &policy)?;
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        ensure_order_mutable(&hydrated.order, "scan_to_pack")?;

        let target = hydrated
            .items
            .iter_mut()
            .find(|i| i.order_item_id == input.order_item_id)
            .ok_or_else(|| conflict_err("Target order item not found for scan-to-pack"))?;
        let next_packed = target.packed_quantity.saturating_add(input.packed_qty_delta);
        if next_packed > target.quantity {
            return Err(val_err(
                "PACK_QTY_EXCEEDED",
                format!("Packed quantity {next_packed} exceeds ordered quantity {}", target.quantity),
            ));
        }
        target.packed_quantity = next_packed;
        target.fulfilled_quantity = target.fulfilled_quantity.max(next_packed);
        let line_id = target.id.clone();
        let next_ful = target.fulfilled_quantity;
        if let Some(ref imei) = input.serial_imei {
            target.serial_imei = Some(require_non_empty(imei, "INVALID_IMEI", "Serial/IMEI", 96)?);
        }

        redecorate_order_totals(&mut hydrated)?;
        let cur_ver = hydrated.order.ledger_version;
        let op_id = UlidId::new().to_string();
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE orders SET pack_weight_grams = ?, pack_photo_b2_key = COALESCE(?, pack_photo_b2_key),
                    fulfillment_status = ?, version = version + 1, last_op_id = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    input.pack_weight_grams.into(),
                    opt_str_sql(clean_photo.as_deref()),
                    hydrated.order.fulfillment_status.to_string().into(),
                    op_id.clone().into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&input.order_id).into(),
                    input.expected_version.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE order_items SET packed_quantity = ?, fulfilled_quantity = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND order_id = ? AND version = ?",
                vec![
                    next_packed.into(),
                    next_ful.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&input.order_item_id).into(),
                    (&input.order_id).into(),
                    cur_ver.into(),
                ],
            ),
        ];
        if let Some(ref imei) = input.serial_imei {
            stmts.push(SqlStmt::new(
                "UPDATE order_line_items SET serial_imei = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![imei.trim().into(), now_ms.into(), (&ctx.shop_id).into(), (&line_id).into()],
            ));
        }
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &input.order_id,
            cur_ver,
            &hydrated.summary,
            now_ms,
        )?);
        let [_, guard] = OrderRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            &input.order_id,
            input.expected_version,
            &op_id,
            now_ms,
        );
        stmts.push(guard);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &input.order_id,
            ctx,
            "SCAN_TO_PACK_VERIFIED",
            &format!("Verified scan-to-pack ({}g)", input.pack_weight_grams),
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.scan_to_pack_verified", json!({ "order_id": input.order_id })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, &input.order_id).await
    }

    pub async fn complete_or_archive_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        archive_reason: Option<String>,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let cur = require_order_record(store, &ctx.shop_id, order_id).await?;
        let (target_st, ev) = match archive_reason {
            Some(ref r) => {
                let _ = require_non_empty(r, "ARCHIVE_REASON_REQUIRED", "Archive reason", 240)?;
                (
                    transition_order_status(cur.status, OrderStatus::Archived)?,
                    DomainEvent::OrderArchived {
                        shop_id: ctx.shop_id.clone(),
                        order_id: order_id.clone(),
                    },
                )
            }
            None => (
                transition_order_status(cur.status, OrderStatus::Completed)?,
                DomainEvent::OrderCompleted {
                    shop_id: ctx.shop_id.clone(),
                    order_id: order_id.clone(),
                },
            ),
        };

        let op_id = UlidId::new().to_string();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET status = ?, completed_at_ms = COALESCE(completed_at_ms, ?),
                archived_at_ms = CASE WHEN ? = 'ARCHIVED' THEN ? ELSE archived_at_ms END,
                archive_reason = COALESCE(?, archive_reason), version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                target_st.to_string().into(),
                if target_st == OrderStatus::Completed { now_ms.into() } else { SqlValue::Null },
                target_st.to_string().into(),
                now_ms.into(),
                opt_str_sql(archive_reason.as_deref()),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                order_id.into(),
                expected_version.into(),
            ],
        )];
        let [_, guard] = OrderRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            order_id,
            expected_version,
            &op_id,
            now_ms,
        );
        stmts.push(guard);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            order_id,
            ctx,
            if target_st == OrderStatus::Archived { "ORDER_ARCHIVED" } else { "ORDER_COMPLETED" },
            &format!("Order marked {target_st}"),
            Map::new(),
            now_ms,
        ));
        let mut mutation = OutboxMutation::named(
            if target_st == OrderStatus::Archived { "order.archived" } else { "order.completed" },
            json!({ "order_id": order_id, "status": target_st }),
        );
        mutation = mutation.with_event(ev);
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }
}
