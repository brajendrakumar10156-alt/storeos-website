//! Return Brick-in-Box QC inspection (`good_quantity` vs `damaged_or_fraud_quantity`),
//! `storeos-inventory` restock hook, and headroom-enforced Return refund settlement (`storeos-order`).

use crate::engine_fsm::transition_return_status;
use crate::engine_totals::redecorate_order_totals;
use crate::engine_totals_credit::validate_return_or_claim_refund_settlement;
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::{ProcessReturnRefundInput, ReceiveReturnQcInput};
use crate::models::{OrderCreditLineDto, OrderCreditLineKind, OrderTransactionDto};
use crate::models_ops::{ReturnDto, ReturnRefundMethod, ReturnStatus};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_ledger_sql_ext::{build_credit_line_stmt, build_transaction_stmt};
use crate::service_returns::OrderReturnsService;
use crate::service_shared::{
    calc_proportion_minor, commit_order_occ_batch, occ_timeline_changes_guard,
    require_hydrated_order, timeline_stmt,
};
use crate::validators::validate_non_negative_minor;
use serde_json::{json, Map};
use storeos_inventory::inputs::AdjustInventoryInput;
use storeos_inventory::InventoryService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, OrderCreditLineId, OrderTransactionId, Paise, RequestContext,
};
use storeos_mod_common::{
    actor_label_for_audit, guard_write, require_non_empty, table_exists, OutboxMutation,
};

impl OrderReturnsService {
    pub async fn receive_return_with_qc(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ReceiveReturnQcInput,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "return", "update")
            .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
        let ret = OrderOpsRepository::find_return_by_id(store, &ctx.shop_id, &input.return_id)
            .await?
            .ok_or_else(|| not_found_err("return", input.return_id.to_string()))?;
        if ret.version != input.expected_version {
            return Err(conflict_err("Return version mismatch on QC receive"));
        }
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &ret.order_id).await?;
        let clean_notes = require_non_empty(&input.qc_notes, "INVALID_QC_NOTES", "QC notes", 500)?;

        let mut stmts = Vec::new();
        let mut total_good_refund_base: i64 = 0;
        let mut total_batch_received: i64 = 0;
        let mut all_fully_received = true;
        let mut restock_calls = Vec::new();

        for ri in &ret.items {
            let outcome = input.items.iter().find(|x| x.order_item_id == ri.item_id);
            let ord_item_ref = hydrated.items.iter().find(|i| i.order_item_id == ri.item_id);
            let Some(out) = outcome else {
                if ri.received_quantity < ri.quantity {
                    all_fully_received = false;
                }
                if input.qc_passed && ri.good_quantity > 0
                    && let Some(ord_item) = ord_item_ref
                {
                    total_good_refund_base = total_good_refund_base.saturating_add(calc_proportion_minor(
                        ord_item.totals.total_minor,
                        ord_item.quantity,
                        ri.good_quantity,
                    ));
                }
                continue;
            };
            if out.good_qty < 0 || out.damaged_or_fraud_qty < 0 {
                return Err(val_err("NEGATIVE_QC_QTY", "QC good/damaged quantities must be >= 0"));
            }
            let batch_qty = out.good_qty.saturating_add(out.damaged_or_fraud_qty);
            let remaining = ri.quantity.saturating_sub(ri.received_quantity);
            if batch_qty == 0 || batch_qty > remaining {
                return Err(val_err(
                    "INVALID_QC_QTY",
                    format!("QC batch qty {batch_qty} invalid against remaining return qty {remaining}"),
                ));
            }
            total_batch_received = total_batch_received.saturating_add(batch_qty);
            let new_recv = ri.received_quantity + batch_qty;
            if new_recv < ri.quantity {
                all_fully_received = false;
            }
            let new_good = ri.good_quantity + out.good_qty;
            let new_damaged = ri.damaged_or_fraud_quantity + out.damaged_or_fraud_qty;

            stmts.push(SqlStmt::new(
                "UPDATE return_items SET received_quantity = ?, good_quantity = ?, damaged_or_fraud_quantity = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![
                    new_recv.into(),
                    new_good.into(),
                    new_damaged.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ri.id).into(),
                ],
            ));

            let ord_item = hydrated
                .items
                .iter_mut()
                .find(|i| i.order_item_id == ri.item_id)
                .ok_or_else(|| conflict_err("Return item missing in order ledger"))?;
            ord_item.return_requested_quantity = ord_item.return_requested_quantity.saturating_sub(batch_qty);
            ord_item.return_received_quantity += out.good_qty;
            ord_item.return_dismissed_quantity += out.damaged_or_fraud_qty;
            ord_item.written_off_quantity += out.damaged_or_fraud_qty;

            stmts.push(SqlStmt::new(
                "UPDATE order_items SET return_requested_quantity = ?, return_received_quantity = ?,
                    return_dismissed_quantity = ?, written_off_quantity = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND order_id = ? AND version = ?",
                vec![
                    ord_item.return_requested_quantity.into(),
                    ord_item.return_received_quantity.into(),
                    ord_item.return_dismissed_quantity.into(),
                    ord_item.written_off_quantity.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ord_item.order_item_id).into(),
                    (&ret.order_id).into(),
                    hydrated.order.ledger_version.into(),
                ],
            ));

            if input.qc_passed && new_good > 0 {
                total_good_refund_base = total_good_refund_base.saturating_add(calc_proportion_minor(
                    ord_item.totals.total_minor,
                    ord_item.quantity,
                    new_good,
                ));
            }
            if out.good_qty > 0
                && let (Some(inv_id), Some(loc_id)) = (
                    out.inventory_item_id.clone(),
                    out.restock_location_id.clone().or_else(|| ret.location_id.clone()),
                )
            {
                restock_calls.push((inv_id, loc_id, out.good_qty));
            }
        }

        let target_st = if all_fully_received {
            ReturnStatus::Received
        } else {
            ReturnStatus::PartiallyReceived
        };
        let next_st = transition_return_status(ret.status, target_st)?;
        let approved_refund = if input.qc_passed {
            total_good_refund_base
                .saturating_sub(ret.restocking_fee_minor)
                .max(0)
        } else {
            0
        };
        let reviewer = actor_label_for_audit(&ctx.actor);

        redecorate_order_totals(&mut hydrated)?;
        stmts.push(SqlStmt::new(
            "UPDATE returns SET status = ?, refund_amount_minor = ?, qc_passed = ?, qc_notes = ?,
                qc_reviewed_by = ?, qc_reviewed_at_ms = ?, received_at_ms = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_st.to_string().into(),
                approved_refund.into(),
                input.qc_passed.into(),
                clean_notes.into(),
                reviewer.into(),
                now_ms.into(),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&input.return_id).into(),
                input.expected_version.into(),
            ],
        ));
        stmts.push(occ_timeline_changes_guard());
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &ret.order_id,
            hydrated.order.ledger_version,
            &hydrated.summary,
            now_ms,
        )?);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &ret.order_id,
            ctx,
            "RETURN_QC_RECEIVED",
            &format!("Return QC completed (passed={}, refund_minor={approved_refund})", input.qc_passed),
            Map::new(),
            now_ms,
        ));
        let mut mutation = OutboxMutation::named(
            "return.received",
            json!({ "return_id": input.return_id, "qc_passed": input.qc_passed, "approved_refund": approved_refund }),
        );
        mutation = mutation.with_event(DomainEvent::ReturnReceived {
            shop_id: ctx.shop_id.clone(),
            order_id: ret.order_id.clone(),
            return_id: input.return_id.clone(),
            received_qty: total_batch_received,
        });
        commit_order_occ_batch(
            store,
            sink,
            ctx,
            stmts,
            mutation,
            now_ms,
            "Return version conflict during QC receive",
        )
        .await?;

        if !restock_calls.is_empty() && table_exists(store, "inventory_levels").await? {
            for (inv_id, loc_id, qty) in restock_calls {
                let _ = InventoryService::restock_returned_inventory(
                    store,
                    sink,
                    ctx,
                    AdjustInventoryInput {
                        inventory_item_id: inv_id,
                        location_id: loc_id,
                        delta: qty,
                        expected_version: None,
                        force_allow_negative: false,
                        reason: Some("RETURN_QC_PASSED".to_string()),
                        reference_id: Some(input.return_id.to_string()),
                    },
                    now_ms,
                )
                .await?;
            }
        }

        OrderOpsRepository::find_return_by_id(store, &ctx.shop_id, &input.return_id)
            .await?
            .ok_or_else(|| not_found_err("return", input.return_id.to_string()))
    }

    pub async fn process_return_refund(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ProcessReturnRefundInput,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "return", "update")
            .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
        let ret = OrderOpsRepository::find_return_by_id(store, &ctx.shop_id, &input.return_id)
            .await?
            .ok_or_else(|| not_found_err("return", input.return_id.to_string()))?;
        if ret.version != input.expected_version {
            return Err(conflict_err("Return version mismatch processing refund"));
        }
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        if !policy.refund_enabled {
            return Err(val_err("REFUNDS_DISABLED", "Refunds are disabled by store policy"));
        }
        if policy.require_qc_before_refund && ret.qc_passed != Some(true) {
            return Err(conflict_err("QC inspection must pass before issuing return refund"));
        }
        let next_st = transition_return_status(ret.status, ReturnStatus::Refunded)?;
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &ret.order_id).await?;
        let method = input.refund_method.unwrap_or(ret.refund_method);
        let refund_amt = validate_non_negative_minor(
            input.requested_refund_minor.unwrap_or(ret.refund_amount_minor),
            "INVALID_REFUND_AMOUNT",
        )?;
        if refund_amt <= 0 {
            return Err(val_err("ZERO_REFUND_AMOUNT", "Refund amount must be positive"));
        }
        Paise(refund_amt).validate_d1_safe()?;
        validate_return_or_claim_refund_settlement(&hydrated, &policy, method, refund_amt)?;

        let mut stmts = Vec::new();
        let mut ret_credit_meta = Map::new();
        ret_credit_meta.insert("is_return_refund".to_string(), json!(true));
        ret_credit_meta.insert("refund_method".to_string(), json!(method.to_string()));
        let cl = OrderCreditLineDto {
            id: OrderCreditLineId::new(),
            shop_id: ctx.shop_id.clone(),
            order_id: ret.order_id.clone(),
            version: hydrated.order.ledger_version,
            kind: if method == ReturnRefundMethod::StoreCredit {
                OrderCreditLineKind::StoreCredit
            } else {
                OrderCreditLineKind::RefundCredit
            },
            reference: Some(ret.display_id.clone()),
            reference_id: Some(ret.id.to_string()),
            amount_minor: refund_amt,
            note: input.note.clone(),
            metadata: ret_credit_meta,
            created_at_ms: now_ms,
        };
        stmts.push(build_credit_line_stmt(&cl, &cl.id, cl.version, now_ms));
        hydrated.credit_lines.push(cl);

        if method == ReturnRefundMethod::OriginalPayment {
            let tx = OrderTransactionDto {
                id: OrderTransactionId::new(),
                shop_id: ctx.shop_id.clone(),
                order_id: ret.order_id.clone(),
                version: hydrated.order.ledger_version,
                amount_minor: -refund_amt,
                currency_code: hydrated.order.currency_code,
                reference: Some("RETURN_REFUND".to_string()),
                reference_id: input.reference_id,
                return_id: Some(ret.id.clone()),
                claim_id: None,
                exchange_id: None,
                payment_collection_id: None,
                is_dispute_hold: false,
                note: input.note,
                metadata: Map::new(),
                created_at_ms: now_ms,
            };
            stmts.push(build_transaction_stmt(&tx, &tx.id, tx.version, now_ms));
            hydrated.transactions.push(tx);
        }

        redecorate_order_totals(&mut hydrated)?;
        stmts.push(SqlStmt::new(
            "UPDATE returns SET status = ?, refund_method = ?, refund_amount_minor = ?, refunded_at_ms = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_st.to_string().into(),
                method.to_string().into(),
                refund_amt.into(),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&input.return_id).into(),
                input.expected_version.into(),
            ],
        ));
        stmts.push(occ_timeline_changes_guard());
        stmts.push(SqlStmt::new(
            "UPDATE orders SET payment_status = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
            vec![
                hydrated.order.payment_status.to_string().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&ret.order_id).into(),
            ],
        ));
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &ret.order_id,
            hydrated.order.ledger_version,
            &hydrated.summary,
            now_ms,
        )?);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &ret.order_id,
            ctx,
            "RETURN_REFUNDED",
            &format!("Return '{}' settled via {method} ({refund_amt} minor)", ret.display_id),
            Map::new(),
            now_ms,
        ));
        commit_order_occ_batch(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("return.refunded", json!({ "return_id": input.return_id, "refund_minor": refund_amt })),
            now_ms,
            "Return version conflict processing refund",
        )
        .await?;
        OrderOpsRepository::find_return_by_id(store, &ctx.shop_id, &input.return_id)
            .await?
            .ok_or_else(|| not_found_err("return", input.return_id.to_string()))
    }
}
