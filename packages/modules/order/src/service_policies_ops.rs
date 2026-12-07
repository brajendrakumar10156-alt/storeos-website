//! Admin `StoreOrderPolicy` CRUD, transactions, dispute holds & resolution, credit lines,
//! zero-PII RTO lookups & analytics (`storeos-order`).

use crate::engine_fsm::validate_refund_within_headroom;
use crate::engine_totals::redecorate_order_totals;
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::{
    AddOrderCreditLineInput, RecordOrderTransactionInput, UpdateStoreOrderPolicyInput,
};
use crate::models::{HydratedOrderDto, OrderCreditLineDto, OrderTransactionDto};
use crate::models_ops::{RtoAnalyticsSummaryDto, StoreOrderPolicyDto};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_ledger_sql_ext::{build_credit_line_stmt, build_transaction_stmt};
use crate::service_shared::{
    guard_order_read, guard_order_write, require_hydrated_order, timeline_stmt,
};
use crate::validators::{merge_and_validate_policy, phone_rto_sha256};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, OrderCreditLineId, OrderId, OrderTransactionId, RequestContext,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, validate_clean_metadata, OutboxMutation,
};

pub struct OrderOpsService;

impl OrderOpsService {
    pub async fn get_store_policy(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<StoreOrderPolicyDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_order_policy", "read")
            .or_else(|_| guard_order_read(ctx))?;
        OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await
    }

    pub async fn update_store_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdateStoreOrderPolicyInput,
        now_ms: i64,
    ) -> Result<StoreOrderPolicyDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_order_policy", "write")?;
        let existing = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        let next = merge_and_validate_policy(existing, input, now_ms)?;
        let stmt = OrderOpsRepository::build_policy_upsert_stmt(&next);
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named("store_order_policy.updated", json!({ "shop_id": ctx.shop_id })),
            now_ms,
        )
        .await?;
        OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await
    }

    pub async fn record_order_transaction(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordOrderTransactionInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        if input.amount_minor == 0 {
            return Err(val_err("ZERO_TRANSACTION", "Transaction amount_minor cannot be 0"));
        }
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        if !input.is_dispute_hold && input.amount_minor < 0 {
            let abs_ref = input.amount_minor.checked_neg().ok_or(EngineError::MathOverflow)?;
            validate_refund_within_headroom(
                hydrated.summary.paid_total_minor,
                hydrated.summary.refunded_total_minor,
                hydrated.summary.disputed_total_minor,
                abs_ref,
            )?;
        } else if input.is_dispute_hold && input.amount_minor < 0 {
            return Err(val_err(
                "INVALID_DISPUTE_HOLD",
                "Dispute hold amount_minor must represent positive contested funds",
            ));
        }

        let tx = OrderTransactionDto {
            id: OrderTransactionId::new(),
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id.clone(),
            version: hydrated.order.ledger_version,
            amount_minor: input.amount_minor,
            currency_code: hydrated.order.currency_code,
            reference: input.reference,
            reference_id: input.reference_id,
            return_id: input.return_id,
            claim_id: input.claim_id,
            exchange_id: None,
            payment_collection_id: input.payment_collection_id,
            is_dispute_hold: input.is_dispute_hold,
            note: input.note,
            metadata: Map::new(),
            created_at_ms: now_ms,
        };
        let mut stmts = vec![build_transaction_stmt(&tx, &tx.id, tx.version, now_ms)];
        hydrated.transactions.push(tx);
        redecorate_order_totals(&mut hydrated)?;
        stmts.push(SqlStmt::new(
            "UPDATE orders SET payment_status = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
            vec![
                hydrated.order.payment_status.to_string().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
            ],
        ));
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
            if input.is_dispute_hold { "DISPUTE_HOLD_RECORDED" } else { "TRANSACTION_RECORDED" },
            &format!("Recorded order transaction ({} minor)", input.amount_minor),
            Map::new(),
            now_ms,
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.transaction_recorded", json!({ "order_id": input.order_id, "amount_minor": input.amount_minor })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, &input.order_id).await
    }

    pub async fn resolve_dispute_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        transaction_id: &OrderTransactionId,
        merchant_won: bool,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, order_id).await?;
        let target = hydrated
            .transactions
            .iter_mut()
            .find(|t| &t.id == transaction_id)
            .ok_or_else(|| not_found_err("order_transaction", transaction_id.to_string()))?;
        if !target.is_dispute_hold {
            return Err(conflict_err("Target transaction is not an active dispute hold"));
        }
        target.is_dispute_hold = false;
        let (new_amt, new_ref) = if merchant_won {
            (0_i64, "DISPUTE_WON")
        } else {
            (-target.amount_minor.abs(), "CHARGEBACK_LOST")
        };
        target.amount_minor = new_amt;

        redecorate_order_totals(&mut hydrated)?;
        let stmts = vec![
            SqlStmt::new(
                "UPDATE order_transactions SET is_dispute_hold = 0, amount_minor = ?, reference = ?
                 WHERE shop_id = ? AND id = ? AND order_id = ?",
                vec![
                    new_amt.into(),
                    new_ref.into(),
                    (&ctx.shop_id).into(),
                    transaction_id.into(),
                    order_id.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE orders SET payment_status = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![
                    hydrated.order.payment_status.to_string().into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    order_id.into(),
                ],
            ),
            OrderRepository::build_summary_upsert_stmt(
                &ctx.shop_id,
                order_id,
                hydrated.order.ledger_version,
                &hydrated.summary,
                now_ms,
            )?,
            timeline_stmt(
                &ctx.shop_id,
                order_id,
                ctx,
                new_ref,
                &format!("Dispute hold resolved (merchant_won={merchant_won})"),
                Map::new(),
                now_ms,
            ),
        ];
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.dispute_resolved", json!({ "order_id": order_id, "merchant_won": merchant_won })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, order_id).await
    }

    pub async fn add_order_credit_line(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AddOrderCreditLineInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_write(ctx, "update")?;
        if input.amount_minor <= 0 {
            return Err(val_err("INVALID_CREDIT_AMOUNT", "Credit line amount must be positive"));
        }
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_CREDIT_METADATA")?;
        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        if hydrated.order.version != input.expected_version {
            return Err(conflict_err("Order version mismatch adding credit line"));
        }
        let cl = OrderCreditLineDto {
            id: OrderCreditLineId::new(),
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id.clone(),
            version: hydrated.order.ledger_version,
            kind: input.kind,
            reference: input.reference,
            reference_id: input.reference_id,
            amount_minor: input.amount_minor,
            note: input.note,
            metadata: input.metadata,
            created_at_ms: now_ms,
        };
        let mut stmts = vec![build_credit_line_stmt(&cl, &cl.id, cl.version, now_ms)];
        hydrated.credit_lines.push(cl);
        redecorate_order_totals(&mut hydrated)?;
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &input.order_id,
            hydrated.order.ledger_version,
            &hydrated.summary,
            now_ms,
        )?);
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.credit_line_added", json!({ "order_id": input.order_id, "amount_minor": input.amount_minor })),
            now_ms,
        )
        .await?;
        require_hydrated_order(store, &ctx.shop_id, &input.order_id).await
    }

    pub async fn lookup_rto_hash_count(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_phone: &str,
    ) -> Result<i64, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rto_hash", "read")
            .or_else(|_| guard_read(ctx, &ctx.shop_id, "order", "read"))?;
        let h = phone_rto_sha256(&ctx.shop_id, raw_phone)?;
        OrderOpsRepository::lookup_customer_rto_hash_count(store, &ctx.shop_id, &h).await
    }

    pub async fn analytics_rto_summary(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        from_ms: Option<i64>,
        to_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<RtoAnalyticsSummaryDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rto_hash", "read")
            .or_else(|_| guard_read(ctx, &ctx.shop_id, "order", "read"))?;
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        OrderOpsRepository::analytics_rto_summary(
            store,
            &ctx.shop_id,
            policy.rto_cod_otp_threshold,
            from_ms,
            to_ms,
        )
        .await
    }
}
