//! Fulfillment/RTO sync (`customer_rto_hashes` increment), Open-Box OTP verification,
//! COD->UPI swap (locked post-ship/RTO), and policy-enforced order cancellation (`storeos-order`).

use crate::engine_fsm::{
    ensure_cod_upi_swap_allowed, ensure_order_cancellable, transition_order_status,
    validate_refund_within_headroom,
};
use crate::engine_totals::redecorate_order_totals;
use crate::errors::{conflict_err, val_err};
use crate::inputs::{CancelOrderInput, SyncShipmentRtoInput};
use crate::models::{HydratedOrderDto, OrderPaymentMode, OrderStatus, OrderTransactionDto};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_ledger_sql_ext::build_transaction_stmt;
use crate::service_shared::{guard_order_write, require_hydrated_order, timeline_stmt};
use crate::validators::{
    phone_rto_sha256, validate_raw_token, validate_storefront_self_cancel,
    verify_shop_salted_token,
};
use serde_json::{json, Map};
use storeos_cart::decoders::{opt_i64_sql, opt_str_sql};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, OrderId, OrderTransactionId, RequestContext, UlidId};
use storeos_mod_common::{commit_with_outbox, guard_write, is_storefront_actor, OutboxMutation};

pub struct OrderFulfillmentSyncService;

impl OrderFulfillmentSyncService {
    pub async fn sync_shipment_or_rto_status(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SyncShipmentRtoInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        if hydrated.order.version != input.expected_version {
            return Err(conflict_err("Order version mismatch syncing shipment/RTO status"));
        }
        let kind = input.event_kind.trim().to_ascii_uppercase();
        let mut next_order_status = hydrated.order.status;
        let mut delivered_at = hydrated.order.delivered_at_ms;
        let mut otp_verified = hydrated.order.open_box_otp_verified;
        let mut rto_phone_hash: Option<String> = None;

        match kind.as_str() {
            "SHIPPED" => {
                if matches!(next_order_status, OrderStatus::Pending | OrderStatus::RequiresAction) {
                    next_order_status = transition_order_status(next_order_status, OrderStatus::Confirmed)?;
                }
                for li in &mut hydrated.items {
                    if li.requires_shipping {
                        li.shipped_quantity = li.quantity;
                        li.fulfilled_quantity = li.quantity;
                    }
                }
            }
            "DELIVERED" => {
                if hydrated.order.cod_otp_required && !hydrated.order.open_box_otp_verified {
                    let stored = OrderRepository::find_secret_token_hash(
                        store,
                        &ctx.shop_id,
                        &input.order_id,
                        "open_box_otp_sha256",
                    )
                    .await?
                    .ok_or_else(|| conflict_err("Open-Box OTP hash missing on protected order"))?;
                    let cand = input.open_box_otp_plain.as_deref().unwrap_or("");
                    if !verify_shop_salted_token(&ctx.shop_id, "open_box_otp", cand, &stored) {
                        return Err(val_err(
                            "INVALID_OPEN_BOX_OTP",
                            "Open-Box OTP verification failed before delivery confirmation",
                        ));
                    }
                    otp_verified = true;
                }
                delivered_at = input.delivered_at_ms.or(Some(now_ms));
                if matches!(next_order_status, OrderStatus::Pending | OrderStatus::RequiresAction) {
                    next_order_status = transition_order_status(next_order_status, OrderStatus::Confirmed)?;
                }
                for li in &mut hydrated.items {
                    if li.requires_shipping {
                        li.shipped_quantity = li.quantity;
                        li.delivered_quantity = li.quantity;
                        li.fulfilled_quantity = li.quantity;
                    }
                }
            }
            "RTO_INITIATED" => {
                next_order_status = transition_order_status(next_order_status, OrderStatus::RtoInitiated)?;
            }
            "RTO_DELIVERED" => {
                next_order_status = transition_order_status(next_order_status, OrderStatus::RtoDelivered)?;
                if let Some(ref ph) = hydrated.order.phone
                    && let Ok(h) = phone_rto_sha256(&ctx.shop_id, ph)
                {
                    rto_phone_hash = Some(h);
                }
            }
            _ => {
                return Err(val_err(
                    "INVALID_SYNC_EVENT_KIND",
                    format!("Unknown shipment/RTO sync kind '{}'", input.event_kind),
                ));
            }
        }

        hydrated.order.status = next_order_status;
        redecorate_order_totals(&mut hydrated)?;

        let op_id = UlidId::new().to_string();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE orders SET status = ?, fulfillment_status = ?, delivered_at_ms = ?,
                open_box_otp_verified = ?, version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                hydrated.order.status.to_string().into(),
                hydrated.order.fulfillment_status.to_string().into(),
                opt_i64_sql(delivered_at),
                otp_verified.into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
                input.expected_version.into(),
            ],
        )];
        for li in &hydrated.items {
            stmts.push(SqlStmt::new(
                "UPDATE order_items SET fulfilled_quantity = ?, shipped_quantity = ?, delivered_quantity = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND order_id = ? AND version = ?",
                vec![
                    li.fulfilled_quantity.into(),
                    li.shipped_quantity.into(),
                    li.delivered_quantity.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&li.order_item_id).into(),
                    (&input.order_id).into(),
                    hydrated.order.ledger_version.into(),
                ],
            ));
        }
        if let Some(ref h) = rto_phone_hash {
            stmts.push(OrderOpsRepository::build_increment_rto_hash_stmt(
                &ctx.shop_id,
                h,
                &input.order_id,
                now_ms,
            ));
        }
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &input.order_id,
            hydrated.order.ledger_version,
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
            &format!("FULFILLMENT_{kind}"),
            &format!("Fulfillment sync: {kind}"),
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.fulfillment_synced", json!({ "order_id": input.order_id, "kind": kind })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, &input.order_id).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn swap_cod_to_upi_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        expected_version: i64,
        raw_swap_token: &str,
        payment_reference: Option<String>,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let clean_tok = validate_raw_token(raw_swap_token, "INVALID_SWAP_TOKEN", "COD UPI swap token")?;
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, order_id).await?;
        if hydrated.order.version != expected_version {
            return Err(conflict_err("Order version changed before COD->UPI swap"));
        }
        if !matches!(hydrated.order.payment_mode, OrderPaymentMode::Cod | OrderPaymentMode::AdvanceCod) {
            return Err(conflict_err("Only COD or AdvanceCOD orders can swap to UPI"));
        }
        ensure_cod_upi_swap_allowed(&hydrated.order)?;

        let stored = OrderRepository::find_secret_token_hash(
            store,
            &ctx.shop_id,
            order_id,
            "cod_upi_swap_token_sha256",
        )
        .await?
        .ok_or_else(|| conflict_err("COD-to-UPI swap token not provisioned for order"))?;
        if !verify_shop_salted_token(&ctx.shop_id, "cod_upi_swap", &clean_tok, &stored) {
            return Err(val_err("INVALID_SWAP_TOKEN", "COD-to-UPI swap token mismatch"));
        }

        let due = hydrated
            .summary
            .current_order_total_minor
            .saturating_sub(hydrated.summary.paid_total_minor);
        let mut stmts = Vec::new();
        if due > 0 {
            let tx = OrderTransactionDto {
                id: OrderTransactionId::new(),
                shop_id: ctx.shop_id.clone(),
                order_id: order_id.clone(),
                version: hydrated.order.ledger_version,
                amount_minor: due,
                currency_code: hydrated.order.currency_code,
                reference: Some("UPI_COD_SWAP".to_string()),
                reference_id: payment_reference,
                return_id: None,
                claim_id: None,
                exchange_id: None,
                payment_collection_id: None,
                is_dispute_hold: false,
                note: Some("Prepaid UPI conversion settled remaining COD balance".to_string()),
                metadata: Map::new(),
                created_at_ms: now_ms,
            };
            stmts.push(build_transaction_stmt(&tx, &tx.id, tx.version, now_ms));
            hydrated.transactions.push(tx);
        }

        hydrated.order.payment_mode = OrderPaymentMode::Prepaid;
        redecorate_order_totals(&mut hydrated)?;

        let op_id = UlidId::new().to_string();
        stmts.push(SqlStmt::new(
            "UPDATE orders SET payment_mode = 'PREPAID', payment_status = ?, version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                hydrated.order.payment_status.to_string().into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                order_id.into(),
                expected_version.into(),
            ],
        ));
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            order_id,
            hydrated.order.ledger_version,
            &hydrated.summary,
            now_ms,
        )?);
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
            "COD_SWAPPED_TO_UPI",
            "Order payment converted from COD to Prepaid UPI",
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.cod_swapped_to_upi", json!({ "order_id": order_id, "paid_added": due })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }

    pub async fn cancel_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CancelOrderInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_write(ctx, &ctx.shop_id, "store_order", "cancel")?;
        } else {
            guard_write(ctx, &ctx.shop_id, "order", "cancel")
                .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
        }
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        if hydrated.order.version != input.expected_version {
            return Err(conflict_err("Order version mismatch on cancel"));
        }
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        let guest_hash = OrderRepository::find_secret_token_hash(
            store,
            &ctx.shop_id,
            &input.order_id,
            "guest_token_sha256",
        )
        .await?;
        validate_storefront_self_cancel(
            &ctx.actor,
            &policy,
            &hydrated.order,
            guest_hash.as_deref(),
            input.guest_lookup_token.as_deref(),
            input.verification_email.as_deref(),
            input.verification_phone.as_deref(),
            now_ms,
        )?;
        ensure_order_cancellable(&hydrated.order, &hydrated.items)?;
        let next_st = transition_order_status(hydrated.order.status, OrderStatus::Canceled)?;

        let mut stmts = Vec::new();
        if input.refund_payments && hydrated.summary.refundable_remaining_minor > 0 {
            let ref_amt = hydrated.summary.refundable_remaining_minor;
            validate_refund_within_headroom(
                hydrated.summary.paid_total_minor,
                hydrated.summary.refunded_total_minor,
                hydrated.summary.disputed_total_minor,
                ref_amt,
            )?;
            let tx = OrderTransactionDto {
                id: OrderTransactionId::new(),
                shop_id: ctx.shop_id.clone(),
                order_id: input.order_id.clone(),
                version: hydrated.order.ledger_version,
                amount_minor: -ref_amt,
                currency_code: hydrated.order.currency_code,
                reference: Some("ORDER_CANCEL_REFUND".to_string()),
                reference_id: None,
                return_id: None,
                claim_id: None,
                exchange_id: None,
                payment_collection_id: None,
                is_dispute_hold: false,
                note: input.reason.clone(),
                metadata: Map::new(),
                created_at_ms: now_ms,
            };
            stmts.push(build_transaction_stmt(&tx, &tx.id, tx.version, now_ms));
            hydrated.transactions.push(tx);
        }

        hydrated.order.status = next_st;
        redecorate_order_totals(&mut hydrated)?;

        let op_id = UlidId::new().to_string();
        stmts.push(SqlStmt::new(
            "UPDATE orders SET status = 'CANCELED', payment_status = ?, fulfillment_status = 'CANCELED',
                canceled_at_ms = ?, cancel_reason = ?, version = version + 1, last_op_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                hydrated.order.payment_status.to_string().into(),
                now_ms.into(),
                opt_str_sql(input.reason.as_deref()),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
                input.expected_version.into(),
            ],
        ));
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &input.order_id,
            hydrated.order.ledger_version,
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
            "ORDER_CANCELED",
            "Order canceled",
            Map::new(),
            now_ms,
        ));
        let mut mutation = OutboxMutation::named("order.canceled", json!({ "order_id": input.order_id }));
        mutation = mutation.with_event(DomainEvent::OrderCanceled {
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id.clone(),
            reason: input.reason,
        });
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        require_hydrated_order(store, &ctx.shop_id, &input.order_id).await
    }
}
