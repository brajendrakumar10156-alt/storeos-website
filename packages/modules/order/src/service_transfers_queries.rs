//! Customer ownership transfers, guest read-only token tracking, redacted field filtering,
//! and tenant-scoped Order/OrderGroup queries (`storeos-order`).

use crate::errors::{conflict_err, forbidden_err, not_found_err, val_err};
use crate::inputs::{
    AcceptOrderTransferInput, GuestOrderLookupInput, OrderListFilter, RequestOrderTransferInput,
};
use crate::models::{HydratedOrderDto, HydratedOrderGroupDto, OrderRecordDto};
use crate::models_ops::{OrderTransferRequestDto, OrderTransferStatus};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_policies_ops::OrderOpsService;
use crate::service_shared::{
    ensure_storefront_owner, guard_order_read, guard_order_write, require_hydrated_order,
    timeline_stmt,
};
use crate::validators::{
    shop_salted_sha256, validate_raw_token, verify_guest_order_tracking_access,
    verify_shop_salted_token, DAY_MS,
};
use serde_json::{json, Map, Value};
use storeos_cart::decoders::opt_str_sql;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, OrderGroupId, OrderId, OrderTransferRequestId, PaginatedResponse, RequestContext,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_read, is_storefront_actor, to_filtered_json,
    OutboxMutation,
};

impl OrderOpsService {
    pub async fn request_order_transfer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RequestOrderTransferInput,
        now_ms: i64,
    ) -> Result<OrderTransferRequestDto, EngineError> {
        guard_order_write(ctx, "update")?;
        let tok = validate_raw_token(&input.plain_transfer_token, "INVALID_TRANSFER_TOKEN", "Transfer token")?;
        let order = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?.order;
        let hash = shop_salted_sha256(&ctx.shop_id, "order_transfer", &tok);
        let id = OrderTransferRequestId::new();
        let ttl = input.ttl_ms.unwrap_or(7 * DAY_MS).clamp(60_000, 30 * DAY_MS);
        let exp = now_ms.saturating_add(ttl);
        let actor = actor_label_for_audit(&ctx.actor);

        let stmt = SqlStmt::new(
            "INSERT INTO order_transfer_requests (
                id, shop_id, order_id, from_customer_id, to_customer_id, transfer_token_sha256,
                status, requested_by_kind, requested_by_id, expires_at_ms, resolved_at_ms, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, 'PENDING', ?, ?, ?, NULL, ?)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
                opt_str_sql(order.customer_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.to_customer_id.as_ref().map(|v| v.as_str())),
                hash.into(),
                "ACTOR".into(),
                actor.into(),
                exp.into(),
                now_ms.into(),
            ],
        );
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named("order.transfer_requested", json!({ "transfer_id": id, "order_id": input.order_id })),
            now_ms,
        )
        .await?;
        let (mut dto, _) = OrderOpsRepository::find_transfer_request(store, &ctx.shop_id, &id)
            .await?
            .ok_or_else(|| not_found_err("order_transfer_request", id.to_string()))?;
        dto.plain_transfer_token = Some(tok);
        Ok(dto)
    }

    pub async fn accept_order_transfer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AcceptOrderTransferInput,
        now_ms: i64,
    ) -> Result<OrderTransferRequestDto, EngineError> {
        let auth_cust = if is_storefront_actor(&ctx.actor) {
            guard_read(ctx, &ctx.shop_id, "store_order", "read")?;
            ctx.actor.customer_id().cloned().ok_or_else(|| {
                forbidden_err("store_order", "customer_login_required_to_accept_transfer")
            })?
        } else {
            guard_order_write(ctx, "update")?;
            let (req, _) = OrderOpsRepository::find_transfer_request(store, &ctx.shop_id, &input.transfer_id)
                .await?
                .ok_or_else(|| not_found_err("order_transfer_request", input.transfer_id.to_string()))?;
            req.to_customer_id.ok_or_else(|| {
                val_err("MISSING_TARGET_CUSTOMER", "Transfer request has no target customer_id")
            })?
        };
        let tok = validate_raw_token(&input.plain_transfer_token, "INVALID_TRANSFER_TOKEN", "Transfer token")?;
        let (req, hash_opt) = OrderOpsRepository::find_transfer_request(store, &ctx.shop_id, &input.transfer_id)
            .await?
            .ok_or_else(|| not_found_err("order_transfer_request", input.transfer_id.to_string()))?;
        if req.status != OrderTransferStatus::Pending || now_ms > req.expires_at_ms {
            return Err(conflict_err("Order transfer request is inactive or expired"));
        }
        let stored = hash_opt.ok_or_else(|| conflict_err("Transfer token hash missing"))?;
        if !verify_shop_salted_token(&ctx.shop_id, "order_transfer", &tok, &stored) {
            return Err(forbidden_err("order_transfer", "invalid_transfer_token"));
        }
        if let Some(ref target_cid) = req.to_customer_id
            && target_cid != &auth_cust
        {
            return Err(forbidden_err("order_transfer", "transfer_target_customer_mismatch"));
        }

        let stmts = vec![
            SqlStmt::new(
                "UPDATE order_transfer_requests SET status = 'ACCEPTED', to_customer_id = ?, resolved_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![(&auth_cust).into(), now_ms.into(), (&ctx.shop_id).into(), (&input.transfer_id).into()],
            ),
            SqlStmt::new(
                "UPDATE orders SET customer_id = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![(&auth_cust).into(), now_ms.into(), (&ctx.shop_id).into(), (&req.order_id).into()],
            ),
            timeline_stmt(
                &ctx.shop_id,
                &req.order_id,
                ctx,
                "ORDER_TRANSFERRED",
                &format!("Order ownership transferred to customer '{auth_cust}'"),
                Map::new(),
                now_ms,
            ),
        ];
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order.transfer_accepted", json!({ "transfer_id": input.transfer_id, "order_id": req.order_id })),
            now_ms,
        )
        .await?;
        let (dto, _) = OrderOpsRepository::find_transfer_request(store, &ctx.shop_id, &input.transfer_id)
            .await?
            .ok_or_else(|| not_found_err("order_transfer_request", input.transfer_id.to_string()))?;
        Ok(dto)
    }

    pub async fn get_order(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        order_id: &OrderId,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_read(ctx)?;
        let hydrated = require_hydrated_order(store, &ctx.shop_id, order_id).await?;
        ensure_storefront_owner(ctx, hydrated.order.customer_id.as_ref())?;
        Ok(hydrated)
    }

    pub async fn get_order_group(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        group_id: &OrderGroupId,
    ) -> Result<HydratedOrderGroupDto, EngineError> {
        guard_order_read(ctx)?;
        let grp = OrderRepository::hydrate_order_group(store, &ctx.shop_id, group_id)
            .await?
            .ok_or_else(|| not_found_err("order_group", group_id.to_string()))?;
        for ord in &grp.orders {
            ensure_storefront_owner(ctx, ord.order.customer_id.as_ref())?;
        }
        Ok(grp)
    }

    pub async fn get_order_by_guest_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: GuestOrderLookupInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        guard_order_read(ctx)?;
        let hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        let stored_hash = OrderRepository::find_secret_token_hash(
            store,
            &ctx.shop_id,
            &input.order_id,
            "guest_token_sha256",
        )
        .await?;
        verify_guest_order_tracking_access(
            &hydrated.order,
            stored_hash.as_deref(),
            &input.guest_token,
            input.email.as_deref(),
            input.phone.as_deref(),
            now_ms,
        )?;
        Ok(hydrated)
    }

    pub async fn list_orders(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        mut filter: OrderListFilter,
    ) -> Result<PaginatedResponse<OrderRecordDto>, EngineError> {
        guard_order_read(ctx)?;
        if is_storefront_actor(&ctx.actor) {
            let auth_cust = ctx.actor.customer_id().cloned().ok_or_else(|| {
                forbidden_err("store_order", "guest_cannot_list_orders")
            })?;
            filter.customer_id = Some(auth_cust);
        }
        OrderRepository::list_orders(store, &ctx.shop_id, &filter).await
    }

    pub async fn get_order_redacted_json(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        order_id: &OrderId,
    ) -> Result<Value, EngineError> {
        let hydrated = Self::get_order(store, ctx, order_id).await?;
        to_filtered_json(ctx, &hydrated)
    }
}
