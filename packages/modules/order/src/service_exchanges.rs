//! `OrderExchange` flow (Admin-configured `exchange_bonus_bps` + signed difference due)
//! and 1-click `CartModuleService::issue_reorder_link` handoff (`storeos-order`).

use crate::engine_totals::decorate_order_totals;
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::CreateOrderExchangeInput;
use crate::models_ops::OrderExchangeDto;
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_shared::{
    allocate_display_id, available_returnable_qty, calc_proportion_minor, ensure_storefront_owner,
    guard_order_entity_write, guard_order_read, require_hydrated_order, timeline_stmt,
};
use crate::validators::validate_return_policy_gates;
use serde_json::{json, Map};
use sha2::{Digest, Sha256};
use storeos_cart::inputs::{IssueReorderLinkInput, RawReorderSourceLine};
use storeos_cart::models::CartLineKind;
use storeos_cart::models_ops::ReorderCartLinkDto;
use storeos_cart::CartModuleService;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, OrderExchangeId, OrderExchangeItemId, OrderId, RequestContext};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, validate_clean_metadata, OutboxMutation,
};
use storeos_store::SequenceDocType;

pub struct OrderExchangesService;

impl OrderExchangesService {
    pub async fn create_and_confirm_exchange(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateOrderExchangeInput,
        now_ms: i64,
    ) -> Result<OrderExchangeDto, EngineError> {
        guard_order_entity_write(ctx, "store_order_exchange", "order_exchange", "create")?;
        if input.inbound_items.is_empty() || input.outbound_items.is_empty() {
            return Err(val_err(
                "INVALID_EXCHANGE_ITEMS",
                "Exchange requires at least 1 inbound and 1 outbound item",
            ));
        }
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_EXCHANGE_METADATA")?;

        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        ensure_storefront_owner(ctx, hydrated.order.customer_id.as_ref())?;
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        if !policy.exchange_enabled {
            return Err(val_err("EXCHANGE_DISABLED", "Exchanges are disabled by store policy"));
        }
        let _ = validate_return_policy_gates(&policy, &hydrated.order, None, now_ms)?;

        let mut inbound_val: i64 = 0;
        let mut stmts = Vec::new();
        for ri in &input.inbound_items {
            if ri.quantity <= 0 {
                return Err(val_err("INVALID_EXCHANGE_QTY", "Inbound qty must be > 0"));
            }
            let ord_item = hydrated
                .items
                .iter_mut()
                .find(|i| i.order_item_id == ri.order_item_id)
                .ok_or_else(|| conflict_err("Exchange inbound item not found on order"))?;
            let avail = available_returnable_qty(ord_item);
            if ri.quantity > avail {
                return Err(val_err("EXCHANGE_QTY_EXCEEDED", "Inbound exchange qty exceeds available qty"));
            }
            inbound_val = inbound_val.saturating_add(calc_proportion_minor(
                ord_item.totals.total_minor,
                ord_item.quantity,
                ri.quantity,
            ));
            ord_item.return_requested_quantity += ri.quantity;
            stmts.push(SqlStmt::new(
                "UPDATE order_items SET return_requested_quantity = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND order_id = ? AND version = ?",
                vec![
                    ord_item.return_requested_quantity.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ord_item.order_item_id).into(),
                    (&input.order_id).into(),
                    hydrated.order.ledger_version.into(),
                ],
            ));
        }

        let mut outbound_val: i64 = 0;
        for out in &input.outbound_items {
            if out.quantity <= 0 || out.unit_price_minor < 0 || out.tax_rate_ppm < 0 {
                return Err(val_err(
                    "INVALID_OUTBOUND_EXCHANGE_LINE",
                    "Invalid outbound exchange qty or price",
                ));
            }
            let line_base = out.unit_price_minor.saturating_mul(out.quantity);
            let tax = i64::try_from((i128::from(line_base) * i128::from(out.tax_rate_ppm)) / 1_000_000)
                .unwrap_or(0);
            outbound_val = outbound_val.saturating_add(line_base).saturating_add(tax);
        }
        let ship_net = input
            .outbound_shipping_minor
            .unwrap_or(0)
            .saturating_add(input.inbound_shipping_minor.unwrap_or(0));
        let bonus = i64::try_from(
            (i128::from(inbound_val) * i128::from(policy.exchange_bonus_bps)) / 10_000,
        )
        .unwrap_or(0);
        let diff_due = outbound_val
            .saturating_add(ship_net)
            .saturating_sub(inbound_val.saturating_add(bonus));

        let ex_id = OrderExchangeId::new();
        let display_id = allocate_display_id(
            store,
            ctx,
            SequenceDocType::Rma,
            None,
            "EXC",
            "order_exchanges",
            0,
            now_ms,
        )
        .await?;
        let actor = actor_label_for_audit(&ctx.actor);

        stmts.push(SqlStmt::new(
            "INSERT INTO order_exchanges (
                id, shop_id, order_id, order_version, display_id, difference_due_minor,
                exchange_bonus_minor, allow_backorder, no_notification, created_by, return_id,
                metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, 1, ?, ?, NULL)",
            vec![
                (&ex_id).into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
                hydrated.order.ledger_version.into(),
                display_id.clone().into(),
                diff_due.into(),
                bonus.into(),
                input.allow_backorder.into(),
                input.no_notification.into(),
                actor.into(),
                OrderRepository::serialize_map(&input.metadata).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        for out in &input.outbound_items {
            let ex_item_id = OrderExchangeItemId::new();
            let placeholder_item = hydrated
                .items
                .first()
                .map(|i| i.order_item_id.clone())
                .ok_or_else(|| conflict_err("Order missing items"))?;
            stmts.push(SqlStmt::new(
                "INSERT INTO order_exchange_items (
                    id, shop_id, exchange_id, order_id, item_id, quantity, unit_price_minor, note, metadata_json, created_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, '{}', ?)",
                vec![
                    (&ex_item_id).into(),
                    (&ctx.shop_id).into(),
                    (&ex_id).into(),
                    (&input.order_id).into(),
                    (&placeholder_item).into(),
                    out.quantity.into(),
                    out.unit_price_minor.into(),
                    Some(out.title.clone()).as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                ],
            ));
        }

        let restock = hydrated.summary.restocking_fee_total_minor;
        let next_bonus = hydrated.summary.exchange_bonus_total_minor.saturating_add(bonus);
        let orig = hydrated.summary.original_order_total_minor;
        decorate_order_totals(&mut hydrated, restock, next_bonus, Some(orig))?;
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
            "EXCHANGE_CREATED",
            &format!("Exchange '{display_id}' created (bonus={bonus}, difference_due={diff_due})"),
            Map::new(),
            now_ms,
        ));
        let mut mutation = OutboxMutation::named(
            "order_exchange.created",
            json!({ "exchange_id": ex_id, "order_id": input.order_id, "difference_due_minor": diff_due }),
        );
        mutation = mutation.with_event(DomainEvent::OrderExchangeCreated {
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id,
            exchange_id: ex_id.clone(),
        });
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        OrderOpsRepository::find_exchange_by_id(store, &ctx.shop_id, &ex_id)
            .await?
            .ok_or_else(|| not_found_err("order_exchange", ex_id.to_string()))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn issue_reorder_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        plain_token: String,
        max_uses: i64,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<ReorderCartLinkDto, EngineError> {
        guard_order_read(ctx)?;
        let hydrated = require_hydrated_order(store, &ctx.shop_id, order_id).await?;
        ensure_storefront_owner(ctx, hydrated.order.customer_id.as_ref())?;

        let raw_lines: Vec<RawReorderSourceLine> = hydrated
            .items
            .iter()
            .filter(|i| i.line_kind == CartLineKind::Product && i.quantity > 0)
            .map(|i| {
                let mut h = Sha256::new();
                h.update(hydrated.order.shop_id.as_str().as_bytes());
                h.update(b":");
                h.update(i.title.as_bytes());
                h.update(i.unit_price_minor.to_le_bytes());
                RawReorderSourceLine {
                    line_kind: CartLineKind::Product,
                    product_id: i.product_id.clone(),
                    variant_id: i.variant_id.clone(),
                    seller_id: i.seller_id.clone(),
                    sku: i.variant_sku.clone(),
                    title: i.title.clone(),
                    quantity: i.quantity,
                    unit_price_minor: i.unit_price_minor,
                    line_checksum_sha256: hex::encode(h.finalize()),
                }
            })
            .collect();

        CartModuleService::issue_reorder_link(
            store,
            sink,
            ctx,
            IssueReorderLinkInput {
                source_order_id: hydrated.order.id,
                customer_id: hydrated.order.customer_id,
                plain_token,
                raw_lines,
                max_uses,
                ttl_ms,
            },
            now_ms,
        )
        .await
    }
}
