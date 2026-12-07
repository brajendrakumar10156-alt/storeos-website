//! RMA Return Reasons, Request Return (serial-returner, unboxing video, COD policy checks),
//! and Return Approval transitions (`storeos-order`).

use crate::decoders_ops::decode_return_reason_row;
use crate::engine_fsm::transition_return_status;
use crate::engine_totals::decorate_order_totals;
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::{RequestReturnInput, UpsertReturnReasonInput};
use crate::models_ops::{ReturnDto, ReturnReasonDto, ReturnStatus};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_shared::{
    allocate_display_id, available_returnable_qty, calc_proportion_minor, ensure_storefront_owner,
    guard_order_entity_write, guard_order_read, require_hydrated_order, timeline_stmt,
};
use crate::validators::{validate_return_policy_gates, DAY_MS};
use serde_json::{json, Map};
use storeos_cart::decoders::opt_str_sql;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, RequestContext, ReturnId, ReturnItemId, ReturnReasonId};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_read, guard_write, require_non_empty,
    validate_clean_metadata, OutboxMutation,
};
use storeos_store::SequenceDocType;

pub struct OrderReturnsService;

impl OrderReturnsService {
    pub async fn upsert_return_reason(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertReturnReasonInput,
        now_ms: i64,
    ) -> Result<ReturnReasonDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "return", "create")
            .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
        let val = require_non_empty(&input.value, "INVALID_RETURN_REASON", "Return reason code", 64)?
            .to_ascii_lowercase();
        let label = require_non_empty(&input.label, "INVALID_RETURN_REASON", "Return reason label", 120)?;
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_RETURN_REASON")?;
        let id = ReturnReasonId::new();

        let stmt = SqlStmt::new(
            "INSERT INTO return_reasons (id, shop_id, value, label, description, parent_return_reason_id, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)
             ON CONFLICT(shop_id, value) DO UPDATE SET
               label = excluded.label, description = excluded.description,
               parent_return_reason_id = excluded.parent_return_reason_id,
               metadata_json = excluded.metadata_json, updated_at_ms = excluded.updated_at_ms, deleted_at_ms = NULL",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                val.clone().into(),
                label.into(),
                opt_str_sql(input.description.as_deref()),
                opt_str_sql(input.parent_return_reason_id.as_ref().map(|v| v.as_str())),
                OrderRepository::serialize_map(&input.metadata).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named("return_reason.upserted", json!({ "shop_id": ctx.shop_id, "value": val })),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, value, label, description, parent_return_reason_id, metadata_json, created_at_ms, updated_at_ms
                 FROM return_reasons WHERE shop_id = ? AND value = ? LIMIT 1",
                vec![(&ctx.shop_id).into(), val.into()],
            )
            .await?
            .ok_or_else(|| not_found_err("return_reason", id.to_string()))?;
        decode_return_reason_row(&row)
    }

    pub async fn list_return_reasons(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<ReturnReasonDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "return", "read").or_else(|_| guard_order_read(ctx))?;
        let rows = store
            .query_all(
                "SELECT id, shop_id, value, label, description, parent_return_reason_id, metadata_json, created_at_ms, updated_at_ms
                 FROM return_reasons WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY value ASC",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        rows.rows.iter().map(decode_return_reason_row).collect()
    }

    pub async fn request_return(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RequestReturnInput,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        guard_order_entity_write(ctx, "store_return", "return", "create")?;
        if input.items.is_empty() {
            return Err(val_err("EMPTY_RETURN_ITEMS", "Return request must specify at least 1 item"));
        }
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_RETURN_METADATA")?;

        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        ensure_storefront_owner(ctx, hydrated.order.customer_id.as_ref())?;
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;

        let clean_video = validate_return_policy_gates(
            &policy,
            &hydrated.order,
            input.unboxing_video_b2_key.as_deref(),
            now_ms,
        )?;
        crate::engine_totals_credit::validate_refund_method_policy(
            &hydrated,
            &policy,
            input.refund_method,
        )?;

        let ret_count_30d = match hydrated.order.customer_id.as_ref() {
            Some(cid) => {
                OrderOpsRepository::count_customer_returns_since(
                    store,
                    &ctx.shop_id,
                    cid,
                    now_ms.saturating_sub(30_i64.saturating_mul(DAY_MS)),
                )
                .await?
            }
            None => 0,
        };
        let serial_flagged = policy.max_returns_per_customer_30d > 0
            && ret_count_30d >= policy.max_returns_per_customer_30d;

        let mut any_remorse = false;
        let mut requested_gross: i64 = 0;
        let ret_id = ReturnId::new();
        let display_id = allocate_display_id(
            store,
            ctx,
            SequenceDocType::Rma,
            None,
            "RET",
            "returns",
            0,
            now_ms,
        )
        .await?;

        let mut stmts = Vec::new();
        let mut item_stmts = Vec::new();
        for ri in &input.items {
            if ri.quantity <= 0 {
                return Err(val_err("INVALID_RETURN_QTY", "Return item quantity must be > 0"));
            }
            let target = hydrated
                .items
                .iter_mut()
                .find(|i| i.order_item_id == ri.order_item_id)
                .ok_or_else(|| conflict_err("Requested return item not found on order"))?;
            let avail = available_returnable_qty(target);
            if ri.quantity > avail {
                return Err(val_err(
                    "RETURN_QTY_EXCEEDS_AVAILABLE",
                    format!("Return qty {} exceeds available unreturned qty {avail}", ri.quantity),
                ));
            }
            target.return_requested_quantity += ri.quantity;
            if ri.is_remorse_return {
                any_remorse = true;
            }
            requested_gross = requested_gross
                .saturating_add(calc_proportion_minor(target.totals.total_minor, target.quantity, ri.quantity));

            let r_item_id = ReturnItemId::new();
            item_stmts.push(SqlStmt::new(
                "INSERT INTO return_items (
                    id, shop_id, return_id, order_id, item_id, reason_id, quantity,
                    received_quantity, good_quantity, damaged_or_fraud_quantity, is_remorse_return,
                    counted_share_bps, note, metadata_json, created_at_ms, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, 0, 0, 0, ?, 10000, ?, '{}', ?, ?)",
                vec![
                    (&r_item_id).into(),
                    (&ctx.shop_id).into(),
                    (&ret_id).into(),
                    (&input.order_id).into(),
                    (&ri.order_item_id).into(),
                    opt_str_sql(ri.reason_id.as_ref().map(|v| v.as_str())),
                    ri.quantity.into(),
                    ri.is_remorse_return.into(),
                    opt_str_sql(ri.note.as_deref()),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
            item_stmts.push(SqlStmt::new(
                "UPDATE order_items SET return_requested_quantity = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND order_id = ? AND version = ?",
                vec![
                    target.return_requested_quantity.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ri.order_item_id).into(),
                    (&input.order_id).into(),
                    hydrated.order.ledger_version.into(),
                ],
            ));
        }

        let restocking_fee = if any_remorse {
            policy.remorse_restocking_fee_minor
        } else {
            0
        };
        let provisional_refund = requested_gross.saturating_sub(restocking_fee).max(0);
        let actor = actor_label_for_audit(&ctx.actor);

        stmts.push(SqlStmt::new(
            "INSERT INTO returns (
                id, shop_id, order_id, order_version, display_id, customer_id, status, location_id,
                refund_method, restocking_fee_minor, refund_amount_minor, unboxing_video_b2_key,
                serial_returner_flagged, no_notification, created_by, requested_at_ms, metadata_json,
                version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, 'REQUESTED', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&ret_id).into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
                hydrated.order.ledger_version.into(),
                display_id.clone().into(),
                opt_str_sql(hydrated.order.customer_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.location_id.as_ref().map(|v| v.as_str())),
                input.refund_method.to_string().into(),
                restocking_fee.into(),
                provisional_refund.into(),
                opt_str_sql(clean_video.as_deref()),
                serial_flagged.into(),
                input.no_notification.into(),
                actor.into(),
                now_ms.into(),
                OrderRepository::serialize_map(&input.metadata).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        stmts.extend(item_stmts);

        let next_restock_tot = hydrated.summary.restocking_fee_total_minor.saturating_add(restocking_fee);
        let bonus = hydrated.summary.exchange_bonus_total_minor;
        let orig = hydrated.summary.original_order_total_minor;
        decorate_order_totals(&mut hydrated, next_restock_tot, bonus, Some(orig))?;
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &input.order_id,
            hydrated.order.ledger_version,
            &hydrated.summary,
            now_ms,
        )?);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &input.order_id,
            ctx,
            "RETURN_REQUESTED",
            &format!("Return '{display_id}' requested (serial_flag={serial_flagged})"),
            Map::new(),
            now_ms,
        ));
        let mut mutation = OutboxMutation::named(
            "return.requested",
            json!({ "return_id": ret_id, "order_id": input.order_id, "serial_returner_flagged": serial_flagged }),
        );
        mutation = mutation.with_event(DomainEvent::ReturnRequested {
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id,
            return_id: ret_id.clone(),
        });
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        OrderOpsRepository::find_return_by_id(store, &ctx.shop_id, &ret_id)
            .await?
            .ok_or_else(|| not_found_err("return", ret_id.to_string()))
    }

    pub async fn approve_return(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        return_id: &ReturnId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "return", "update")
            .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
        let ret = OrderOpsRepository::find_return_by_id(store, &ctx.shop_id, return_id)
            .await?
            .ok_or_else(|| not_found_err("return", return_id.to_string()))?;
        if ret.version != expected_version {
            return Err(conflict_err("Return version mismatch on approve"));
        }
        let next = transition_return_status(ret.status, ReturnStatus::Approved)?;
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE returns SET status = ?, approved_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    next.to_string().into(),
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    return_id.into(),
                    expected_version.into(),
                ],
            )],
            OutboxMutation::named("return.approved", json!({ "return_id": return_id })),
            now_ms,
        )
        .await?;
        OrderOpsRepository::find_return_by_id(store, &ctx.shop_id, return_id)
            .await?
            .ok_or_else(|| not_found_err("return", return_id.to_string()))
    }
}
