//! Helper builders & auto-claim / RTO / RVP-QC handlers for `OrderTrackingSyncService` (`<= 300` lines).

use crate::engine_fsm::transition_order_status;
use crate::errors::val_err;
use crate::inputs_tracking::SyncLineQtyInput;
use crate::models::{HydratedOrderDto, OrderLineItemDto, OrderStatus};
use crate::models_ops::{OrderClaimReason, OrderClaimType};
use crate::service_shared::{
    allocate_display_id, commit_order_occ_batch, occ_timeline_changes_guard, timeline_stmt,
};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, FulfillmentId, OrderClaimId, OrderClaimItemId, OrderId, RequestContext, ShopId,
    UlidId,
};
use storeos_mod_common::{actor_label_for_audit, commit_with_outbox, OutboxMutation};
use storeos_store::SequenceDocType;

pub(crate) fn resolve_item_by_key<'a>(
    items: &'a [OrderLineItemDto],
    key: &str,
) -> Option<&'a OrderLineItemDto> {
    let clean = key.trim();
    if clean.is_empty() {
        return None;
    }
    items
        .iter()
        .find(|li| li.id.as_str() == clean)
        .or_else(|| items.iter().find(|li| li.order_item_id.as_str() == clean))
        .or_else(|| {
            items
                .iter()
                .find(|li| li.variant_id.as_ref().is_some_and(|v| v.as_str() == clean))
        })
        .or_else(|| items.iter().find(|li| li.variant_sku.as_deref() == Some(clean)))
}

pub(crate) fn resolve_item_from_spec<'a>(
    items: &'a [OrderLineItemDto],
    spec: &SyncLineQtyInput,
) -> Option<&'a OrderLineItemDto> {
    spec.line_item_id
        .as_deref()
        .and_then(|k| resolve_item_by_key(items, k))
        .or_else(|| {
            spec.order_item_id
                .as_deref()
                .and_then(|k| resolve_item_by_key(items, k))
        })
        .or_else(|| {
            spec.variant_id
                .as_deref()
                .and_then(|k| resolve_item_by_key(items, k))
        })
        .or_else(|| spec.sku.as_deref().and_then(|k| resolve_item_by_key(items, k)))
        .or_else(|| items.first())
}

pub(crate) fn dedup_insert_stmt(
    shop_id: &ShopId,
    event_key: &str,
    order_id: &OrderId,
    kind_name: &str,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO processed_sync_events (event_key, shop_id, order_id, event_kind, processed_at_ms)
         VALUES (?, ?, ?, ?, ?)",
        vec![
            event_key.into(),
            shop_id.into(),
            order_id.into(),
            kind_name.into(),
            now_ms.into(),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_rto_escalated(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    hydrated: &HydratedOrderDto,
    event_key: &str,
    fulfillment_id: &FulfillmentId,
    attempt_no: i64,
    reason_code: &str,
    now_ms: i64,
) -> Result<(), EngineError> {
    let next_status = if matches!(
        hydrated.order.status,
        OrderStatus::Confirmed | OrderStatus::Pending | OrderStatus::RequiresAction
    ) {
        transition_order_status(OrderStatus::Confirmed, OrderStatus::RtoInitiated)?
    } else {
        hydrated.order.status
    };
    let op_id = UlidId::new().to_string();
    let mut details = Map::new();
    details.insert("fulfillment_id".into(), json!(fulfillment_id));
    details.insert("attempt_no".into(), json!(attempt_no));
    details.insert("reason_code".into(), json!(reason_code));

    let stmts = vec![
        SqlStmt::new(
            "UPDATE orders SET status = ?, fulfillment_status = 'RTO_INITIATED',
             version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_status.to_string().into(),
                op_id.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&hydrated.order.id).into(),
                hydrated.order.version.into(),
            ],
        ),
        occ_timeline_changes_guard(),
        dedup_insert_stmt(
            &ctx.shop_id,
            event_key,
            &hydrated.order.id,
            "RTO_ESCALATED",
            now_ms,
        ),
        timeline_stmt(
            &ctx.shop_id,
            &hydrated.order.id,
            ctx,
            "RTO_ESCALATED",
            &format!("RTO escalated after attempt #{attempt_no}: {reason_code}"),
            details,
            now_ms,
        ),
    ];
    commit_order_occ_batch(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "order.rto_escalated_synced",
            json!({ "order_id": hydrated.order.id }),
        ),
        now_ms,
        "Order version conflict syncing RtoEscalated",
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_rvp_qc(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    hydrated: &HydratedOrderDto,
    event_key: &str,
    fulfillment_id: &FulfillmentId,
    qc_passed: bool,
    qc_failure_reason: Option<&str>,
    affected_items: &[SyncLineQtyInput],
    now_ms: i64,
) -> Result<(), EngineError> {
    if !qc_passed {
        let reason_txt = qc_failure_reason.unwrap_or("Doorstep RVP QC check failed");
        let note = format!("RVP QC failed on fulfillment {fulfillment_id}: {reason_txt}");
        return open_auto_claim_with_dedup(
            store,
            sink,
            ctx,
            hydrated,
            event_key,
            "RVP_QC_FAILED",
            OrderClaimReason::Damaged,
            affected_items,
            &note,
            now_ms,
        )
        .await;
    }
    let op_id = UlidId::new().to_string();
    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE orders SET fulfillment_status = 'RETURNED', version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                op_id.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&hydrated.order.id).into(),
                hydrated.order.version.into(),
            ],
        ),
        occ_timeline_changes_guard(),
    ];
    for spec in affected_items {
        if spec.quantity > 0
            && let Some(item) = resolve_item_from_spec(&hydrated.items, spec)
        {
            stmts.push(SqlStmt::new(
                "UPDATE order_items
                 SET returned_quantity = MIN(quantity, returned_quantity + ?),
                     return_received_quantity = MIN(quantity, return_received_quantity + ?),
                     updated_at_ms = ?
                 WHERE shop_id = ? AND order_id = ? AND version = ? AND id = ?",
                vec![
                    spec.quantity.into(),
                    spec.quantity.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&hydrated.order.id).into(),
                    hydrated.order.ledger_version.into(),
                    (&item.order_item_id).into(),
                ],
            ));
        }
    }
    stmts.push(dedup_insert_stmt(
        &ctx.shop_id,
        event_key,
        &hydrated.order.id,
        "RVP_QC_PASSED",
        now_ms,
    ));
    commit_order_occ_batch(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "order.rvp_qc_passed_synced",
            json!({ "order_id": hydrated.order.id }),
        ),
        now_ms,
        "Order version conflict syncing RvpQcRecorded",
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_auto_claim_with_dedup(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    hydrated: &HydratedOrderDto,
    event_key: &str,
    kind_name: &str,
    reason: OrderClaimReason,
    affected_items: &[SyncLineQtyInput],
    note: &str,
    now_ms: i64,
) -> Result<(), EngineError> {
    let claim_id = OrderClaimId::new();
    let display_id = allocate_display_id(
        store,
        ctx,
        SequenceDocType::Rma,
        None,
        "CLM",
        "order_claims",
        0,
        now_ms,
    )
    .await?;
    let actor = actor_label_for_audit(&ctx.actor);
    let cust_sql = hydrated
        .order
        .customer_id
        .as_ref()
        .map_or(SqlValue::Null, Into::into);

    let mut stmts = vec![SqlStmt::new(
        "INSERT INTO order_claims (id, shop_id, order_id, order_version, display_id, customer_id, claim_type, status, refund_method, refund_amount_minor, no_notification, created_by, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, 'OPEN', 'ORIGINAL_PAYMENT', 0, 0, ?, '{}', 1, ?, ?, NULL)",
        vec![
            (&claim_id).into(),
            (&ctx.shop_id).into(),
            (&hydrated.order.id).into(),
            hydrated.order.ledger_version.into(),
            display_id.clone().into(),
            cust_sql,
            OrderClaimType::Refund.to_string().into(),
            actor.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )];

    let fallback = vec![SyncLineQtyInput {
        quantity: 1,
        ..Default::default()
    }];
    let specs = if affected_items.is_empty() {
        fallback.as_slice()
    } else {
        affected_items
    };
    for spec in specs {
        let item = resolve_item_from_spec(&hydrated.items, spec)
            .ok_or_else(|| val_err("MISSING_CLAIM_ITEM", "Order has no matching item for claim"))?;
        let ci_id = OrderClaimItemId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO order_claim_items (id, shop_id, claim_id, order_id, item_id, reason, quantity, is_additional_item, unit_price_minor, note, metadata_json, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 0, NULL, ?, '{}', ?)",
            vec![
                (&ci_id).into(),
                (&ctx.shop_id).into(),
                (&claim_id).into(),
                (&hydrated.order.id).into(),
                (&item.order_item_id).into(),
                reason.to_string().into(),
                spec.quantity.max(1).into(),
                note.into(),
                now_ms.into(),
            ],
        ));
    }

    stmts.push(dedup_insert_stmt(
        &ctx.shop_id,
        event_key,
        &hydrated.order.id,
        kind_name,
        now_ms,
    ));
    stmts.push(timeline_stmt(
        &ctx.shop_id,
        &hydrated.order.id,
        ctx,
        kind_name,
        &format!("Auto-opened claim '{display_id}': {note}"),
        Map::new(),
        now_ms,
    ));
    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "order.auto_claim_opened",
            json!({ "order_id": hydrated.order.id, "claim_id": claim_id }),
        ),
        now_ms,
    )
    .await?;
    Ok(())
}
