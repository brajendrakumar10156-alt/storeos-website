//! Idempotent `order <-> fulfillment <-> tracking` sync (`DeliveryPodCaptured`, `RtoEscalated`,
//! `RvpQcRecorded`, `WeightDiscrepancyDetected`) & 3-crate COD->UPI swap + retryable outbox
//! reconciler (`storeos-order`).

use crate::errors::val_err;
use crate::inputs_tracking::{
    ConsumeSyncEventInput, SwapCodToUpiInput, TrackingSyncEventKind,
};
use crate::models::{HydratedOrderDto, OrderFulfillmentStatus, OrderPaymentMode};
use crate::models_ops::OrderClaimReason;
use crate::repository::OrderRepository;
use crate::service_fulfillment_sync::OrderFulfillmentSyncService;
use crate::service_shared::{
    commit_order_occ_batch, guard_order_write, occ_timeline_changes_guard,
    require_hydrated_order, timeline_stmt,
};
use crate::service_tracking_claims::{
    apply_rto_escalated, apply_rvp_qc, dedup_insert_stmt, open_auto_claim_with_dedup,
    resolve_item_by_key,
};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use storeos_fulfillment::service_anomalies::FulfillmentAnomalyService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    DeliveryTaskId, EngineError, FulfillmentId, OrderId, Paise, RequestContext, ShopId, UlidId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, require_non_empty, row_str, OutboxMutation,
};
use storeos_tracking::service_dispatch::DispatchService;

pub struct OrderTrackingSyncService;

impl OrderTrackingSyncService {
    /// Consumes a tracking or fulfillment event idempotently using `processed_sync_events`.
    pub async fn consume_fulfillment_or_tracking_event(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ConsumeSyncEventInput,
        now_ms: i64,
    ) -> Result<bool, EngineError> {
        guard_order_write(ctx, "update")?;
        let clean_key =
            require_non_empty(&input.event_key, "INVALID_SYNC_EVENT_KEY", "Sync event key", 128)?;
        if store
            .query_one_opt(
                "SELECT event_key FROM processed_sync_events WHERE shop_id = ? AND event_key = ? LIMIT 1",
                vec![(&ctx.shop_id).into(), clean_key.clone().into()],
            )
            .await?
            .is_some()
        {
            return Ok(false);
        }
        let hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        match input.kind {
            TrackingSyncEventKind::DeliveryPodCaptured {
                fulfillment_id,
                delivery_task_id,
                delivered_qty_by_key,
                otp_verified,
                delivered_at_ms,
            } => {
                Self::apply_pod_captured(
                    store,
                    sink,
                    ctx,
                    &hydrated,
                    &clean_key,
                    (&fulfillment_id, &delivery_task_id),
                    &delivered_qty_by_key,
                    otp_verified,
                    delivered_at_ms.unwrap_or(now_ms),
                    now_ms,
                )
                .await?;
            }
            TrackingSyncEventKind::RtoEscalated {
                fulfillment_id,
                attempt_no,
                reason_code,
            } => {
                apply_rto_escalated(
                    store,
                    sink,
                    ctx,
                    &hydrated,
                    &clean_key,
                    &fulfillment_id,
                    attempt_no,
                    &reason_code,
                    now_ms,
                )
                .await?;
            }
            TrackingSyncEventKind::RvpQcRecorded {
                fulfillment_id,
                qc_passed,
                qc_failure_reason,
                affected_items,
            } => {
                apply_rvp_qc(
                    store,
                    sink,
                    ctx,
                    &hydrated,
                    &clean_key,
                    &fulfillment_id,
                    qc_passed,
                    qc_failure_reason.as_deref(),
                    &affected_items,
                    now_ms,
                )
                .await?;
            }
            TrackingSyncEventKind::WeightDiscrepancyDetected {
                fulfillment_id,
                billed_weight_grams,
                chargeable_weight_grams,
                affected_items,
            } => {
                let note = format!(
                    "Carrier weight discrepancy ({fulfillment_id}): billed={billed_weight_grams}g, chargeable={chargeable_weight_grams}g"
                );
                open_auto_claim_with_dedup(
                    store,
                    sink,
                    ctx,
                    &hydrated,
                    &clean_key,
                    "WEIGHT_DISCREPANCY",
                    OrderClaimReason::WeightDiscrepancy,
                    &affected_items,
                    &note,
                    now_ms,
                )
                .await?;
            }
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_pod_captured(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        hydrated: &HydratedOrderDto,
        event_key: &str,
        (fulfillment_id, task_id): (&FulfillmentId, &DeliveryTaskId),
        qty_map: &BTreeMap<String, i64>,
        otp_verified: bool,
        delivered_at: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        let mut updated_qtys: BTreeMap<String, i64> = BTreeMap::new();
        for (k, &q) in qty_map {
            if q > 0
                && let Some(item) = resolve_item_by_key(&hydrated.items, k)
            {
                let next_del = item.delivered_quantity.saturating_add(q).min(item.quantity);
                updated_qtys.insert(item.order_item_id.to_string(), next_del);
            }
        }
        let all_shippable_delivered = hydrated.items.iter().all(|li| {
            if !li.requires_shipping {
                return true;
            }
            let del = updated_qtys
                .get(li.order_item_id.as_str())
                .copied()
                .unwrap_or(li.delivered_quantity);
            del >= li.quantity
        });
        let next_ful_status = if all_shippable_delivered {
            OrderFulfillmentStatus::Delivered
        } else {
            OrderFulfillmentStatus::PartiallyDelivered
        };

        let op_id = UlidId::new().to_string();
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE orders
                 SET fulfillment_status = ?, delivered_at_ms = COALESCE(delivered_at_ms, ?),
                     open_box_otp_verified = CASE WHEN ? = 1 THEN 1 ELSE open_box_otp_verified END,
                     collectable_cod_minor = 0, version = version + 1, last_op_id = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    next_ful_status.to_string().into(),
                    delivered_at.into(),
                    if otp_verified { 1_i64 } else { 0_i64 }.into(),
                    op_id.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&hydrated.order.id).into(),
                    hydrated.order.version.into(),
                ],
            ),
            occ_timeline_changes_guard(),
        ];

        for li in &hydrated.items {
            if let Some(&new_del) = updated_qtys.get(li.order_item_id.as_str()) {
                let new_ful = li.fulfilled_quantity.max(new_del);
                stmts.push(SqlStmt::new(
                    "UPDATE order_items
                     SET delivered_quantity = ?, fulfilled_quantity = ?, updated_at_ms = ?
                     WHERE shop_id = ? AND order_id = ? AND version = ? AND id = ?",
                    vec![
                        new_del.into(),
                        new_ful.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&hydrated.order.id).into(),
                        hydrated.order.ledger_version.into(),
                        (&li.order_item_id).into(),
                    ],
                ));
            }
        }

        stmts.push(dedup_insert_stmt(
            &ctx.shop_id,
            event_key,
            &hydrated.order.id,
            "DELIVERY_POD_CAPTURED",
            now_ms,
        ));
        let mut details = Map::new();
        details.insert("fulfillment_id".into(), json!(fulfillment_id));
        details.insert("delivery_task_id".into(), json!(task_id));
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &hydrated.order.id,
            ctx,
            "POD_DELIVERED",
            "Rider POD captured & delivery synced to order items",
            details,
            now_ms,
        ));

        commit_order_occ_batch(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "order.pod_delivered_synced",
                json!({ "order_id": hydrated.order.id }),
            ),
            now_ms,
            "Order version conflict syncing DeliveryPodCaptured",
        )
        .await?;
        Ok(())
    }

    /// Converts COD -> Prepaid UPI across `storeos-order`, `storeos-fulfillment` & `storeos-tracking`,
    /// emitting `DomainEvent::OrderCodSwappedToUpi` for retryable outbox convergence.
    pub async fn swap_cod_to_upi_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SwapCodToUpiInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        let before = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        let previous_cod_minor = Paise(
            before
                .summary
                .current_order_total_minor
                .saturating_sub(before.summary.paid_total_minor)
                .max(0),
        );
        let swapped = OrderFulfillmentSyncService::swap_cod_to_upi_occ(
            store,
            sink,
            ctx,
            &input.order_id,
            input.expected_version,
            &input.raw_swap_token,
            input.payment_reference,
            now_ms,
        )
        .await?;

        let ev = DomainEvent::OrderCodSwappedToUpi {
            shop_id: ctx.shop_id.clone(),
            order_id: swapped.order.id.clone(),
            order_group_id: swapped.order.order_group_id.clone(),
            previous_cod_minor,
        };
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE orders SET collectable_cod_minor = 0, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&swapped.order.id).into()],
            )],
            OutboxMutation::from_event(ev)?,
            now_ms,
        )
        .await?;

        let fids = match input.fulfillment_id {
            Some(fid) => vec![fid],
            None => Self::list_order_fulfillment_ids(store, &ctx.shop_id, &swapped.order.id).await?,
        };
        for fid in &fids {
            let _ = FulfillmentAnomalyService::sync_cod_swapped_to_upi(store, ctx, fid, now_ms)
                .await?;
            let _ = DispatchService::sync_cod_swapped_to_upi(store, sink, ctx, fid, now_ms).await?;
        }
        OrderRepository::hydrate_order(store, &ctx.shop_id, &swapped.order.id)
            .await?
            .ok_or_else(|| val_err("ORDER_NOT_FOUND", "Order disappeared after COD swap"))
    }

    /// Retryable outbox worker reconciler zeroing any lagging `fulfillment` or `tracking` COD.
    pub async fn reconcile_cod_swap_from_outbox(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        now_ms: i64,
    ) -> Result<bool, EngineError> {
        guard_write(ctx, &ctx.shop_id, "order", "update")?;
        let hydrated = require_hydrated_order(store, &ctx.shop_id, order_id).await?;
        if hydrated.order.payment_mode != OrderPaymentMode::Prepaid {
            return Ok(false);
        }
        let mut changed = false;
        let fids = Self::list_order_fulfillment_ids(store, &ctx.shop_id, order_id).await?;
        for fid in &fids {
            if FulfillmentAnomalyService::sync_cod_swapped_to_upi(store, ctx, fid, now_ms).await?
            {
                changed = true;
            }
            if DispatchService::sync_cod_swapped_to_upi(store, sink, ctx, fid, now_ms).await? {
                changed = true;
            }
        }
        Ok(changed)
    }

    async fn list_order_fulfillment_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
    ) -> Result<Vec<FulfillmentId>, EngineError> {
        let res = store
            .query_all(
                "SELECT id FROM fulfillments WHERE shop_id = ? AND order_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), order_id.into()],
            )
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for r in &res.rows {
            out.push(FulfillmentId::parse(&row_str(r, "id")?)?);
        }
        Ok(out)
    }
}
