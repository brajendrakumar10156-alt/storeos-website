//! Versioned `OrderChange` flow: `begin` (Admin Hybrid/StrictSingle lock), `add_action`,
//! `preview` (non-mutating virtual clone), and `confirm` (atomic v+1 ledger snapshot) (`storeos-order`).

use crate::engine_changes::apply_change_actions_virtual;
use crate::engine_fsm::{ensure_order_mutable, transition_order_change_status};
use crate::errors::{conflict_err, not_found_err};
use crate::inputs::{AddOrderChangeActionInput, BeginOrderChangeInput};
use crate::models::HydratedOrderDto;
use crate::models_ops::{OrderChangeDto, OrderChangePreviewDto, OrderChangeStatus, OrderChangeType};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_changes_ops::compute_summary_delta;
use crate::service_ledger_sql::append_versioned_children_stmts;
use crate::service_shared::{
    empty_change_actions_err, ensure_can_begin_order_change, guard_order_entity_write,
    guard_order_read, guard_order_write, is_change_editable, next_change_action_ordering,
    normalize_action_details, require_hydrated_order, require_order_record, timeline_stmt,
    DEFAULT_ORDER_LOCK_TTL_MS,
};
use serde_json::{json, Map};
use storeos_cart::decoders::{opt_i64_sql, opt_str_sql};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, OrderChangeActionId, OrderChangeId, RequestContext, UlidId,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, validate_clean_metadata, OutboxMutation,
};

pub struct OrderChangesService;

impl OrderChangesService {
    pub async fn begin_order_change(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: BeginOrderChangeInput,
        now_ms: i64,
    ) -> Result<OrderChangeDto, EngineError> {
        guard_order_entity_write(ctx, "store_order", "order_change", "create")
            .or_else(|_| guard_order_write(ctx, "update"))?;
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_CHANGE_METADATA")?;

        let order = require_order_record(store, &ctx.shop_id, &input.order_id).await?;
        ensure_order_mutable(&order, "begin_order_change")?;
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;

        let active_edits =
            OrderOpsRepository::count_active_changes(store, &ctx.shop_id, &input.order_id, true)
                .await?;
        let active_all =
            OrderOpsRepository::count_active_changes(store, &ctx.shop_id, &input.order_id, false)
                .await?;
        ensure_can_begin_order_change(&policy, active_edits, active_all, input.change_type)?;

        let cid = OrderChangeId::new();
        let target_ver = if input.change_type == OrderChangeType::Edit {
            order.ledger_version + 1
        } else {
            order.ledger_version
        };
        let actor = actor_label_for_audit(&ctx.actor);

        let stmt = SqlStmt::new(
            "INSERT INTO order_changes (
                id, shop_id, order_id, return_id, claim_id, exchange_id, version, change_type,
                description, status, internal_note, created_by, requested_by, requested_at_ms,
                carry_over_promotions, no_notification, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, NULL, NULL, NULL, ?, ?, ?, 'PENDING', ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&cid).into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
                target_ver.into(),
                input.change_type.to_string().into(),
                opt_str_sql(input.description.as_deref()),
                opt_str_sql(input.internal_note.as_deref()),
                actor.clone().into(),
                actor.into(),
                now_ms.into(),
                input.carry_over_promotions.into(),
                input.no_notification.into(),
                OrderRepository::serialize_map(&input.metadata).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );
        let tl = timeline_stmt(
            &ctx.shop_id,
            &input.order_id,
            ctx,
            "ORDER_CHANGE_STARTED",
            &format!("Started {:?} change (target version {target_ver})", input.change_type),
            Map::new(),
            now_ms,
        );
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt, tl],
            OutboxMutation::named("order_change.created", json!({ "order_change_id": cid, "order_id": input.order_id })),
            now_ms,
        )
        .await?;
        OrderOpsRepository::find_order_change(store, &ctx.shop_id, &cid)
            .await?
            .ok_or_else(|| not_found_err("order_change", cid.to_string()))
    }

    pub async fn add_change_action(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AddOrderChangeActionInput,
        now_ms: i64,
    ) -> Result<OrderChangeDto, EngineError> {
        guard_order_entity_write(ctx, "store_order", "order_change", "create")
            .or_else(|_| guard_order_write(ctx, "update"))?;
        let change = OrderOpsRepository::find_order_change(store, &ctx.shop_id, &input.order_change_id)
            .await?
            .ok_or_else(|| not_found_err("order_change", input.order_change_id.to_string()))?;
        if !is_change_editable(&change) {
            return Err(conflict_err("Cannot add actions to finalized or canceled OrderChange"));
        }
        let _ = validate_clean_metadata(&input.details, "SECRET_IN_CHANGE_DETAILS")?;
        let ordering = next_change_action_ordering(&change)?;
        let details_json = normalize_action_details(&input.details)?;
        let aid = OrderChangeActionId::new();

        let stmts = vec![
            SqlStmt::new(
                "INSERT INTO order_change_actions (
                    id, shop_id, order_id, order_change_id, return_id, claim_id, exchange_id,
                    ordering, version, action, reference, reference_id, amount_minor, internal_note,
                    details_json, applied, created_at_ms, deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, NULL)",
                vec![
                    (&aid).into(),
                    (&ctx.shop_id).into(),
                    (&change.order_id).into(),
                    (&change.id).into(),
                    opt_str_sql(change.return_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(change.claim_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(change.exchange_id.as_ref().map(|v| v.as_str())),
                    ordering.into(),
                    change.version.into(),
                    input.action.to_string().into(),
                    opt_str_sql(input.reference.as_deref()),
                    opt_str_sql(input.reference_id.as_deref()),
                    opt_i64_sql(input.amount_minor),
                    opt_str_sql(input.internal_note.as_deref()),
                    details_json.into(),
                    now_ms.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE order_changes SET status = 'REQUESTED', updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&change.id).into()],
            ),
        ];
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order_change.action_added", json!({ "order_change_id": change.id, "action_id": aid })),
            now_ms,
        )
        .await?;
        OrderOpsRepository::find_order_change(store, &ctx.shop_id, &change.id)
            .await?
            .ok_or_else(|| not_found_err("order_change", change.id.to_string()))
    }

    pub async fn preview_order_change(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        order_change_id: &OrderChangeId,
    ) -> Result<OrderChangePreviewDto, EngineError> {
        guard_order_read(ctx)?;
        let change = OrderOpsRepository::find_order_change(store, &ctx.shop_id, order_change_id)
            .await?
            .ok_or_else(|| not_found_err("order_change", order_change_id.to_string()))?;
        empty_change_actions_err(&change.actions)?;

        let orig = require_hydrated_order(store, &ctx.shop_id, &change.order_id).await?;
        let mut preview = orig.clone();
        apply_change_actions_virtual(&mut preview, &change.actions)?;
        let summary_diff = compute_summary_delta(&orig.summary, &preview.summary);
        Ok(OrderChangePreviewDto {
            order_change: change,
            preview_order: preview,
            summary_diff,
        })
    }

    pub async fn confirm_order_change(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_change_id: &OrderChangeId,
        expected_order_version: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_entity_write(ctx, "order_change", "order_change", "update")
            .or_else(|_| guard_order_write(ctx, "update"))?;
        let change = OrderOpsRepository::find_order_change(store, &ctx.shop_id, order_change_id)
            .await?
            .ok_or_else(|| not_found_err("order_change", order_change_id.to_string()))?;
        let next_change_st = transition_order_change_status(change.status, OrderChangeStatus::Confirmed)?;
        empty_change_actions_err(&change.actions)?;

        let lock_owner = OrderOpsRepository::acquire_order_lock(
            store,
            &ctx.shop_id,
            &change.order_id,
            DEFAULT_ORDER_LOCK_TTL_MS,
            now_ms,
        )
        .await?;

        let res = Self::confirm_locked(
            store,
            sink,
            ctx,
            &change,
            next_change_st,
            expected_order_version,
            now_ms,
        )
        .await;
        let _ = OrderOpsRepository::release_order_lock(
            store,
            &ctx.shop_id,
            &change.order_id,
            &lock_owner,
        )
        .await;
        res
    }

    async fn confirm_locked(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        change: &OrderChangeDto,
        next_change_st: OrderChangeStatus,
        expected_order_version: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &change.order_id).await?;
        ensure_order_mutable(&hydrated.order, "confirm_order_change")?;
        if hydrated.order.version != expected_order_version {
            return Err(conflict_err(format!(
                "Order version mismatch: expected {expected_order_version}, got {}",
                hydrated.order.version
            )));
        }

        let new_occ_ver = expected_order_version + 1;
        let target_ledger_ver = hydrated.order.ledger_version + 1;
        apply_change_actions_virtual(&mut hydrated, &change.actions)?;
        hydrated.order.version = new_occ_ver;
        hydrated.order.ledger_version = target_ledger_ver;

        let op_id = UlidId::new().to_string();
        let actor = actor_label_for_audit(&ctx.actor);
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET version = ?, ledger_version = ?, payment_status = ?, fulfillment_status = ?,
                last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                new_occ_ver.into(),
                target_ledger_ver.into(),
                hydrated.order.payment_status.to_string().into(),
                hydrated.order.fulfillment_status.to_string().into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&change.order_id).into(),
                expected_order_version.into(),
            ],
        )];
        append_versioned_children_stmts(&mut stmts, &hydrated, target_ledger_ver, now_ms)?;
        stmts.push(SqlStmt::new(
            "UPDATE order_changes SET status = ?, version = ?, confirmed_by = ?, confirmed_at_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![
                next_change_st.to_string().into(),
                target_ledger_ver.into(),
                actor.into(),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&change.id).into(),
            ],
        ));
        stmts.push(SqlStmt::new(
            "UPDATE order_change_actions SET applied = 1, version = ? WHERE shop_id = ? AND order_change_id = ?",
            vec![target_ledger_ver.into(), (&ctx.shop_id).into(), (&change.id).into()],
        ));
        stmts.push(SqlStmt::new(
            "INSERT INTO order_locks (order_id, shop_id, owner_token, expires_at_ms, updated_at_ms)
             SELECT ?, ?, '', 0, 0 WHERE NOT EXISTS (
                 SELECT 1 FROM orders WHERE shop_id = ? AND id = ? AND last_op_id = ? AND deleted_at_ms IS NULL
             )",
            vec![
                (&change.order_id).into(),
                (&ctx.shop_id).into(),
                (&ctx.shop_id).into(),
                (&change.order_id).into(),
                op_id.into(),
            ],
        ));
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &change.order_id,
            ctx,
            "ORDER_CHANGE_CONFIRMED",
            &format!("Confirmed order change into ledger version {target_ledger_ver}"),
            Map::new(),
            now_ms,
        ));

        let ev = DomainEvent::OrderChangeConfirmed {
            shop_id: ctx.shop_id.clone(),
            order_id: change.order_id.clone(),
            order_change_id: change.id.clone(),
            change_type: change.change_type.to_string(),
            new_version: new_occ_ver,
        };
        let mut mutation = OutboxMutation::named(
            "order_change.confirmed",
            json!({ "order_id": change.order_id, "order_change_id": change.id, "version": target_ledger_ver }),
        );
        mutation = mutation.with_event(ev);
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        require_hydrated_order(store, &ctx.shop_id, &change.order_id).await
    }
}
