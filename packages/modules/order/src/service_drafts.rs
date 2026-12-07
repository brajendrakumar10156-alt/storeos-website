//! Admin Draft Orders, Quote-to-Order conversion, and auto-expiration of unconfirmed orders (`storeos-order`).

use crate::engine_fsm::transition_order_status;
use crate::errors::{conflict_err, val_err};
use crate::inputs::CreateDraftOrderInput;
use crate::models::{HydratedOrderDto, OrderStatus};
use crate::repository::OrderRepository;
use crate::service_drafts_map::build_draft_hydrated_order;
use crate::service_ledger_sql::{
    append_versioned_children_stmts, build_insert_order_stmt, OrderSecretHashes,
};
use crate::service_shared::{
    allocate_display_id, guard_order_write, require_hydrated_order, require_order_record,
    timeline_stmt,
};
use crate::validators::{
    shop_salted_sha256, validate_b2b_po_dates, validate_optional_email, validate_raw_token,
    MAX_ORDER_LINES,
};
use serde_json::Map;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, OrderId, RequestContext, UlidId};
use storeos_mod_common::{commit_with_outbox, row_typed_id, validate_clean_metadata, OutboxMutation};
use storeos_store::SequenceDocType;

pub struct OrderDraftsService;

impl OrderDraftsService {
    pub async fn create_draft_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateDraftOrderInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "create")?;
        if input.items.is_empty() || input.items.len() > MAX_ORDER_LINES {
            return Err(val_err(
                "INVALID_DRAFT_ITEMS",
                format!("Draft order requires 1..={MAX_ORDER_LINES} line items"),
            ));
        }
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_ORDER_METADATA")?;
        let email = validate_optional_email(input.email.clone())?;
        let clean_po = validate_b2b_po_dates(
            input.po_number.as_deref(),
            input.po_date_ms,
            input.ship_until_ms,
        )?;
        let pay_hash = match input.pay_link_token.as_deref() {
            Some(tok) => Some(shop_salted_sha256(
                &ctx.shop_id,
                "order_pay_link",
                &validate_raw_token(tok, "INVALID_PAY_LINK_TOKEN", "Pay link token")?,
            )),
            None => None,
        };
        let display_id = allocate_display_id(
            store,
            ctx,
            SequenceDocType::Order,
            input.sequence_code.as_deref(),
            "ORD-DFT",
            "orders",
            0,
            now_ms,
        )
        .await?;

        let order_id = OrderId::new();
        let hydrated = build_draft_hydrated_order(
            &ctx.shop_id,
            &order_id,
            display_id.clone(),
            email,
            clean_po,
            input,
            now_ms,
        )?;
        let secrets = OrderSecretHashes {
            pay_link_token_sha256: pay_hash,
            ..Default::default()
        };
        let mut stmts = vec![build_insert_order_stmt(&hydrated.order, &secrets)];
        append_versioned_children_stmts(&mut stmts, &hydrated, 1, now_ms)?;
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &order_id,
            ctx,
            "ORDER_DRAFT_CREATED",
            &format!("Draft order '{display_id}' created"),
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "order.draft_created",
                serde_json::json!({ "order_id": order_id.as_str(), "display_id": display_id }),
            ),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, &order_id).await
    }

    pub async fn convert_draft_to_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let existing = require_order_record(store, &ctx.shop_id, order_id).await?;
        if !existing.is_draft || existing.status != OrderStatus::Draft {
            return Err(conflict_err("Only draft orders in DRAFT status can be converted"));
        }
        let next_st = transition_order_status(existing.status, OrderStatus::Pending)?;
        let op_id = UlidId::new().to_string();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET is_draft = 0, status = ?, version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_st.to_string().into(),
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
            "DRAFT_CONVERTED",
            "Draft order converted to active PENDING order",
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "order.draft_converted",
                serde_json::json!({ "order_id": order_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }

    /// Expires stale `PENDING` / `REQUIRES_ACTION` orders whose `expires_at_ms <= now_ms`.
    pub async fn expire_stale_unconfirmed_orders(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<Vec<OrderId>, EngineError> {
        guard_order_write(ctx, "update")?;
        let rows = store
            .query_all(
                "SELECT id FROM orders
                 WHERE shop_id = ? AND status IN ('PENDING', 'REQUIRES_ACTION')
                   AND expires_at_ms IS NOT NULL AND expires_at_ms <= ? AND deleted_at_ms IS NULL
                 LIMIT 100",
                vec![(&ctx.shop_id).into(), now_ms.into()],
            )
            .await?;
        if rows.rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::with_capacity(rows.rows.len());
        let mut stmts = Vec::with_capacity(rows.rows.len() * 2);
        for r in &rows.rows {
            let oid: OrderId = row_typed_id(r, "id")?;
            stmts.push(SqlStmt::new(
                "UPDATE orders SET status = 'EXPIRED', fulfillment_status = 'CANCELED', updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND status IN ('PENDING', 'REQUIRES_ACTION')",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&oid).into()],
            ));
            stmts.push(timeline_stmt(
                &ctx.shop_id,
                &oid,
                ctx,
                "ORDER_AUTO_EXPIRED",
                "Unconfirmed order expired after timeout window",
                Map::new(),
                now_ms,
            ));
            ids.push(oid);
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "order.batch_expired",
                serde_json::json!({ "shop_id": ctx.shop_id, "count": ids.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(ids)
    }
}
