//! Shared RBAC guards, storefront ownership enforcement, sequential `display_id`
//! allocation, and zero-PII token/audit helpers for `storeos-order`.

use crate::errors::{conflict_err, forbidden_err, not_found_err, val_err};
use crate::models::{OrderCreditLineKind, OrderLineItemDto, OrderRecordDto};
use crate::models_ops::{OrderChangeActionDto, OrderChangeDto, StoreOrderPolicyDto};
use crate::repository_ops::OrderOpsRepository;
use serde_json::{Map, Value};
use storeos_cart::models::CreditLineKind;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CustomerId, EngineError, OrderId, RequestContext, ShopId};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_read, guard_write, is_storefront_actor,
    row_i64, table_exists, OutboxMutation,
};
use storeos_store::{SequenceDocType, StoreSequenceService};

pub const DEFAULT_ORDER_LOCK_TTL_MS: i64 = 15_000;

pub fn guard_order_read(ctx: &RequestContext) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_read(ctx, &ctx.shop_id, "store_order", "read")
    } else {
        guard_read(ctx, &ctx.shop_id, "order", "read")
    }
}

pub fn guard_order_write(ctx: &RequestContext, op: &str) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_write(ctx, &ctx.shop_id, "store_order", op)
    } else {
        guard_write(ctx, &ctx.shop_id, "order", op)
    }
}

pub fn guard_order_entity_write(
    ctx: &RequestContext,
    storefront_resource: &str,
    merchant_resource: &str,
    op: &str,
) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_write(ctx, &ctx.shop_id, storefront_resource, op)
    } else {
        guard_write(ctx, &ctx.shop_id, merchant_resource, op)
    }
}

/// Ensures authenticated storefront customers can only view/act on their own orders.
pub fn ensure_storefront_owner(
    ctx: &RequestContext,
    order_customer_id: Option<&CustomerId>,
) -> Result<(), EngineError> {
    if !is_storefront_actor(&ctx.actor) {
        return Ok(());
    }
    let Some(auth_cust) = ctx.actor.customer_id() else {
        return Err(forbidden_err("store_order", "customer_login_required"));
    };
    if order_customer_id != Some(auth_cust) {
        return Err(forbidden_err("store_order", "cross_customer_order_access"));
    }
    Ok(())
}

/// Allocates a sequential display ID via `storeos-store` when configured, else monotonic fallback.
#[allow(clippy::too_many_arguments)]
pub async fn allocate_display_id(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    doc_type: SequenceDocType,
    seq_code: Option<&str>,
    fallback_prefix: &str,
    table_name: &str,
    offset: usize,
    now_ms: i64,
) -> Result<String, EngineError> {
    let default_code = match doc_type {
        SequenceDocType::Order => "ORD",
        SequenceDocType::Rma => "RMA",
        SequenceDocType::Invoice => "INV",
        SequenceDocType::CreditNote => "CRN",
        SequenceDocType::Quote => "QUO",
        SequenceDocType::Payment => "PAY",
        SequenceDocType::Shipment => "SHP",
    };
    let code = seq_code.unwrap_or(default_code);

    if table_exists(store, "store_sequences").await? {
        match StoreSequenceService::allocate_next_number(store, ctx, doc_type, code, now_ms).await {
            Ok(formatted) => return Ok(formatted),
            Err(EngineError::NotFound { .. }) => {}
            Err(other) => return Err(other),
        }
    }

    let sql = format!("SELECT COUNT(1) AS cnt FROM {table_name} WHERE shop_id = ?");
    let row = store.query_one_opt(&sql, vec![(&ctx.shop_id).into()]).await?;
    let base_count = row.as_ref().and_then(|r| row_i64(r, "cnt").ok()).unwrap_or(0);
    let next_num = base_count + i64::try_from(offset).unwrap_or(0) + 1;
    Ok(format!("{fallback_prefix}-{next_num:06}"))
}

pub fn map_cart_credit_kind(kind: CreditLineKind) -> OrderCreditLineKind {
    match kind {
        CreditLineKind::GiftCard => OrderCreditLineKind::GiftCard,
        CreditLineKind::StoreCredit => OrderCreditLineKind::StoreCredit,
        CreditLineKind::LoyaltyPoints => OrderCreditLineKind::LoyaltyPoints,
        CreditLineKind::CompanyCredit => OrderCreditLineKind::CompanyCredit,
    }
}

pub fn ensure_can_begin_order_change(
    policy: &StoreOrderPolicyDto,
    active_edits: i64,
    active_all: i64,
    change_type: crate::models_ops::OrderChangeType,
) -> Result<(), EngineError> {
    use crate::models_ops::{OrderChangeLockMode, OrderChangeType};
    match policy.order_change_lock_mode {
        OrderChangeLockMode::StrictSingle => {
            if active_all > 0 {
                return Err(EngineError::Conflict {
                    message: "Only 1 active OrderChange/RMA is allowed at a time (StrictSingle policy)".to_string(),
                });
            }
        }
        OrderChangeLockMode::Hybrid => {
            if change_type == OrderChangeType::Edit && active_edits > 0 {
                return Err(EngineError::Conflict {
                    message: "Only 1 active structural OrderEdit is allowed per order at a time (Hybrid policy)".to_string(),
                });
            }
            if active_edits > 0 && change_type != OrderChangeType::Edit {
                return Err(EngineError::Conflict {
                    message: "Finish or cancel active structural OrderEdit before creating Return/Claim".to_string(),
                });
            }
        }
    }
    Ok(())
}

pub fn available_returnable_qty(item: &OrderLineItemDto) -> i64 {
    let base = if item.delivered_quantity > 0 {
        item.delivered_quantity
    } else if !item.requires_shipping {
        item.quantity
    } else {
        item.fulfilled_quantity
    };
    let used = item
        .return_requested_quantity
        .saturating_add(item.return_received_quantity)
        .saturating_add(item.return_dismissed_quantity)
        .saturating_add(item.written_off_quantity);
    base.saturating_sub(used).max(0)
}

pub fn timeline_stmt(
    shop_id: &ShopId,
    order_id: &OrderId,
    ctx: &RequestContext,
    event_kind: &str,
    summary: &str,
    details: Map<String, Value>,
    now_ms: i64,
) -> SqlStmt {
    let actor = actor_label_for_audit(&ctx.actor);
    OrderOpsRepository::build_timeline_stmt(
        shop_id, order_id, event_kind, &actor, summary, &details, now_ms,
    )
}

pub async fn require_order_record(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    order_id: &OrderId,
) -> Result<OrderRecordDto, EngineError> {
    crate::repository::OrderRepository::find_order_record(store, shop_id, order_id)
        .await?
        .ok_or_else(|| not_found_err("order", order_id.to_string()))
}

pub async fn require_hydrated_order(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    order_id: &OrderId,
) -> Result<crate::models::HydratedOrderDto, EngineError> {
    crate::repository::OrderRepository::hydrate_order(store, shop_id, order_id)
        .await?
        .ok_or_else(|| not_found_err("order", order_id.to_string()))
}

pub fn next_change_action_ordering(change: &OrderChangeDto) -> Result<i64, EngineError> {
    if change.actions.len() >= 100 {
        return Err(val_err("TOO_MANY_CHANGE_ACTIONS", "Maximum 100 actions per OrderChange exceeded"));
    }
    Ok(change.actions.iter().map(|a| a.ordering).max().unwrap_or(0) + 1)
}

pub fn normalize_action_details(raw: &Map<String, Value>) -> Result<String, EngineError> {
    serde_json::to_string(raw)
        .map_err(|e| EngineError::Permanent(format!("Failed serializing change details: {e}")))
}

pub fn is_change_editable(change: &OrderChangeDto) -> bool {
    matches!(
        change.status,
        crate::models_ops::OrderChangeStatus::Pending
            | crate::models_ops::OrderChangeStatus::Requested
    )
}

pub fn occ_timeline_changes_guard() -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO order_timeline_events (id, shop_id, order_id, event_kind, actor_label, summary, details_json, created_at_ms)
         SELECT NULL, NULL, '', '', '', '', '{}', 0 WHERE changes() = 0",
        Vec::new(),
    )
}

pub async fn commit_order_occ_batch(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    stmts: Vec<SqlStmt>,
    mutation: OutboxMutation,
    now_ms: i64,
    conflict_msg: &str,
) -> Result<Vec<SqlQueryResult>, EngineError> {
    match commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await {
        Ok(res) => Ok(res),
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("NOT NULL constraint failed")
                || msg.contains("constraint failed")
                || msg.contains("Conflict")
            {
                Err(conflict_err(conflict_msg))
            } else {
                Err(err)
            }
        }
    }
}

pub fn calc_proportion_minor(unit_total_minor: i64, item_qty: i64, target_qty: i64) -> i64 {
    if item_qty <= 0 || target_qty <= 0 {
        return 0;
    }
    let val = (i128::from(unit_total_minor) * i128::from(target_qty)) / i128::from(item_qty);
    i64::try_from(val.max(0)).unwrap_or(0)
}

pub fn empty_change_actions_err(actions: &[OrderChangeActionDto]) -> Result<(), EngineError> {
    if actions.is_empty() {
        return Err(val_err(
            "EMPTY_ORDER_CHANGE",
            "OrderChange must have at least one action before preview or confirm",
        ));
    }
    Ok(())
}
