//! `decline` / `cancel` pending OrderChange, non-destructive `revert_last_version`,
//! and `OrderSummaryTotals` preview diff computation (`storeos-order`).

use crate::engine_fsm::{ensure_order_mutable, transition_order_change_status};
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::models::{HydratedOrderDto, OrderSummaryTotals};
use crate::models_ops::{OrderChangeDto, OrderChangeStatus};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_changes::OrderChangesService;
use crate::service_ledger_sql::append_versioned_children_stmts;
use crate::service_shared::{
    guard_order_entity_write, guard_order_write, require_hydrated_order, require_order_record,
    timeline_stmt,
};
use serde_json::{json, Map};
use storeos_cart::decoders::opt_str_sql;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, OrderChangeId, OrderId, RequestContext, UlidId};
use storeos_mod_common::{actor_label_for_audit, commit_with_outbox, OutboxMutation};

impl OrderChangesService {
    pub async fn decline_or_cancel_change(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_change_id: &OrderChangeId,
        target: OrderChangeStatus,
        reason: Option<String>,
        now_ms: i64,
    ) -> Result<OrderChangeDto, EngineError> {
        guard_order_entity_write(ctx, "store_order", "order_change", "update")
            .or_else(|_| guard_order_write(ctx, "update"))?;
        if !matches!(target, OrderChangeStatus::Declined | OrderChangeStatus::Canceled) {
            return Err(val_err("INVALID_TARGET_STATUS", "Target must be DECLINED or CANCELED"));
        }
        let change = OrderOpsRepository::find_order_change(store, &ctx.shop_id, order_change_id)
            .await?
            .ok_or_else(|| not_found_err("order_change", order_change_id.to_string()))?;
        let next = transition_order_change_status(change.status, target)?;
        let actor = actor_label_for_audit(&ctx.actor);

        let stmt = if next == OrderChangeStatus::Declined {
            SqlStmt::new(
                "UPDATE order_changes SET status = 'DECLINED', declined_by = ?, declined_reason = ?, declined_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![
                    actor.into(),
                    opt_str_sql(reason.as_deref()),
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    order_change_id.into(),
                ],
            )
        } else {
            SqlStmt::new(
                "UPDATE order_changes SET status = 'CANCELED', canceled_by = ?, canceled_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![
                    actor.into(),
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    order_change_id.into(),
                ],
            )
        };
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named("order_change.closed", json!({ "order_change_id": order_change_id, "status": next })),
            now_ms,
        )
        .await?;
        OrderOpsRepository::find_order_change(store, &ctx.shop_id, order_change_id)
            .await?
            .ok_or_else(|| not_found_err("order_change", order_change_id.to_string()))
    }

    /// Reverts the latest confirmed edit non-destructively by cloning `version - 1` into `version + 1`.
    pub async fn revert_last_version(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_entity_write(ctx, "order_change", "order_change", "update")
            .or_else(|_| guard_order_write(ctx, "update"))?;
        let cur = require_order_record(store, &ctx.shop_id, order_id).await?;
        ensure_order_mutable(&cur, "revert_last_version")?;
        if cur.version != expected_version || cur.ledger_version <= 1 {
            return Err(conflict_err("Cannot revert version: ledger_version <= 1 or version mismatch"));
        }
        let _latest = OrderOpsRepository::find_latest_confirmed_change(
            store,
            &ctx.shop_id,
            order_id,
            cur.ledger_version,
        )
        .await?
        .ok_or_else(|| conflict_err("No confirmed edit found at current version to revert"))?;

        let mut prev_hydrated = OrderRepository::hydrate_order_at_version(
            store,
            &ctx.shop_id,
            order_id,
            Some(cur.ledger_version - 1),
        )
        .await?
        .ok_or_else(|| not_found_err("order", order_id.to_string()))?;
        let next_occ_ver = cur.version + 1;
        let next_ledger_ver = cur.ledger_version + 1;
        prev_hydrated.order.version = next_occ_ver;
        prev_hydrated.order.ledger_version = next_ledger_ver;

        let op_id = UlidId::new().to_string();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET version = ?, ledger_version = ?, payment_status = ?, fulfillment_status = ?, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_occ_ver.into(),
                next_ledger_ver.into(),
                prev_hydrated.order.payment_status.to_string().into(),
                prev_hydrated.order.fulfillment_status.to_string().into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                order_id.into(),
                expected_version.into(),
            ],
        )];
        append_versioned_children_stmts(&mut stmts, &prev_hydrated, next_ledger_ver, now_ms)?;
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            order_id,
            ctx,
            "ORDER_VERSION_REVERTED",
            &format!(
                "Reverted ledger {} back to snapshot {} as ledger {next_ledger_ver}",
                cur.ledger_version,
                cur.ledger_version - 1
            ),
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.version_reverted", json!({ "order_id": order_id, "new_version": next_occ_ver })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }
}

pub fn compute_summary_delta(a: &OrderSummaryTotals, b: &OrderSummaryTotals) -> OrderSummaryTotals {
    OrderSummaryTotals {
        item_subtotal_minor: b.item_subtotal_minor - a.item_subtotal_minor,
        item_tax_total_minor: b.item_tax_total_minor - a.item_tax_total_minor,
        item_discount_total_minor: b.item_discount_total_minor - a.item_discount_total_minor,
        item_total_minor: b.item_total_minor - a.item_total_minor,
        shipping_subtotal_minor: b.shipping_subtotal_minor - a.shipping_subtotal_minor,
        shipping_tax_total_minor: b.shipping_tax_total_minor - a.shipping_tax_total_minor,
        shipping_discount_total_minor: b.shipping_discount_total_minor - a.shipping_discount_total_minor,
        shipping_total_minor: b.shipping_total_minor - a.shipping_total_minor,
        subtotal_minor: b.subtotal_minor - a.subtotal_minor,
        tax_total_minor: b.tax_total_minor - a.tax_total_minor,
        discount_total_minor: b.discount_total_minor - a.discount_total_minor,
        credit_line_total_minor: b.credit_line_total_minor - a.credit_line_total_minor,
        gift_card_paid_minor: b.gift_card_paid_minor - a.gift_card_paid_minor,
        store_credit_paid_minor: b.store_credit_paid_minor - a.store_credit_paid_minor,
        loyalty_points_paid_minor: b.loyalty_points_paid_minor - a.loyalty_points_paid_minor,
        refundable_credit_remaining_minor: b.refundable_credit_remaining_minor - a.refundable_credit_remaining_minor,
        restocking_fee_total_minor: b.restocking_fee_total_minor - a.restocking_fee_total_minor,
        exchange_bonus_total_minor: b.exchange_bonus_total_minor - a.exchange_bonus_total_minor,
        original_order_total_minor: b.original_order_total_minor - a.original_order_total_minor,
        current_order_total_minor: b.current_order_total_minor - a.current_order_total_minor,
        accounting_total_minor: b.accounting_total_minor - a.accounting_total_minor,
        paid_total_minor: b.paid_total_minor - a.paid_total_minor,
        refunded_total_minor: b.refunded_total_minor - a.refunded_total_minor,
        disputed_total_minor: b.disputed_total_minor - a.disputed_total_minor,
        refundable_remaining_minor: b.refundable_remaining_minor - a.refundable_remaining_minor,
        transaction_total_minor: b.transaction_total_minor - a.transaction_total_minor,
        pending_return_total_minor: b.pending_return_total_minor - a.pending_return_total_minor,
        pending_difference_minor: b.pending_difference_minor - a.pending_difference_minor,
        delivered_pct_bps: b.delivered_pct_bps - a.delivered_pct_bps,
        billed_pct_bps: b.billed_pct_bps - a.billed_pct_bps,
    }
}
