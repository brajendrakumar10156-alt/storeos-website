//! Atomic `OrderGroup` persistence, Cart completion, and Payment/Inventory sibling binding (`storeos-order`).

use crate::engine_totals::decorate_order_totals;
use crate::errors::not_found_err;
use crate::inputs::PlaceOrderFromCartInput;
use crate::models::{HydratedOrderGroupDto, OrderGroupDto};
use crate::models_ops::StoreOrderPolicyDto;
use crate::repository::OrderRepository;
use crate::service_ledger_sql::{
    append_versioned_children_stmts, build_insert_order_stmt, OrderSecretHashes,
};
use crate::service_placement_map::{build_split_hydrated_order, is_vague_address};
use crate::service_shared::{allocate_display_id, timeline_stmt};
use serde_json::Map;
use storeos_cart::decoders::opt_str_sql;
use storeos_cart::models::HydratedCartDto;
use storeos_cart::models_ops::{CartCompletionClaimOutcome, CheckoutReadinessReport};
use storeos_cart::CartModuleService;
use storeos_inventory::InventoryService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, OrderGroupId, OrderId, Paise, RequestContext};
use storeos_mod_common::{commit_with_outbox, table_exists, OutboxMutation};
use storeos_payment::repository::PaymentRepository;
use storeos_payment::PaymentModuleService;
use storeos_store::SequenceDocType;

#[allow(clippy::too_many_arguments)]
pub async fn persist_order_group_and_hooks(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: &PlaceOrderFromCartInput,
    policy: &StoreOrderPolicyDto,
    cart: &HydratedCartDto,
    claim: &CartCompletionClaimOutcome,
    readiness: &CheckoutReadinessReport,
    effective_covered: i64,
    rto_score: i64,
    rto_reasons: Vec<String>,
    global_hit: bool,
    cod_otp_req: bool,
    open_box_otp_required: bool,
    clean_po: Option<String>,
    gst_state_code: Option<String>,
    phone: Option<String>,
    secrets: &OrderSecretHashes,
    now_ms: i64,
) -> Result<HydratedOrderGroupDto, EngineError> {
    let group_id = OrderGroupId::new();
    let group_display = allocate_display_id(
        store,
        ctx,
        SequenceDocType::Order,
        input.sequence_code.as_deref(),
        "OG",
        "order_groups",
        0,
        now_ms,
    )
    .await?;

    let group_dto = OrderGroupDto {
        id: group_id.clone(),
        shop_id: ctx.shop_id.clone(),
        display_id: group_display,
        customer_id: cart.cart.customer_id.clone(),
        company_id: cart.cart.company_id.clone(),
        cart_id: Some(cart.cart.id.clone()),
        currency_code: cart.cart.currency_code,
        status: "ACTIVE".to_string(),
        metadata: input.metadata.clone(),
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let mut stmts = vec![SqlStmt::new(
        "INSERT INTO order_groups (id, shop_id, display_id, customer_id, company_id, cart_id, currency_code, status, metadata_json, last_op_id, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, 1, ?, ?, NULL)",
        vec![
            (&group_dto.id).into(),
            (&group_dto.shop_id).into(),
            group_dto.display_id.clone().into(),
            opt_str_sql(group_dto.customer_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(group_dto.company_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(group_dto.cart_id.as_ref().map(|v| v.as_str())),
            group_dto.currency_code.as_str().into(),
            group_dto.status.clone().into(),
            OrderRepository::serialize_map(&group_dto.metadata).into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )];

    let splits = &readiness.split_plan.seller_splits;
    let mut created_order_ids = Vec::with_capacity(splits.len());
    let grand_payable = readiness.payable_total_minor.max(1);
    let mut remaining_paid = effective_covered;
    let vague_landmark = is_vague_address(cart.shipping_address.as_ref());

    for (idx, split) in splits.iter().enumerate() {
        let oid = OrderId::new();
        let o_display = allocate_display_id(
            store,
            ctx,
            SequenceDocType::Order,
            None,
            "ORD",
            "orders",
            idx,
            now_ms,
        )
        .await?;

        let share_paid = if idx + 1 == splits.len() {
            remaining_paid
        } else {
            let p = (i128::from(effective_covered) * i128::from(split.payable_total_minor))
                / i128::from(grand_payable);
            let p_i64 = i64::try_from(p.max(0)).unwrap_or(0).min(remaining_paid);
            remaining_paid -= p_i64;
            p_i64
        };

        let mut hydrated = build_split_hydrated_order(
            ctx,
            input,
            policy,
            cart,
            split,
            &group_id,
            &oid,
            o_display,
            share_paid,
            rto_score,
            rto_reasons.clone(),
            global_hit,
            cod_otp_req || open_box_otp_required,
            readiness.requires_b2b_approval,
            clean_po.clone(),
            gst_state_code.clone(),
            vague_landmark,
            phone.clone(),
            now_ms,
        )?;
        decorate_order_totals(&mut hydrated, 0, 0, None)?;
        hydrated.order.margin_minor = hydrated
            .summary
            .item_subtotal_minor
            .saturating_sub(hydrated.summary.item_discount_total_minor)
            .saturating_sub(hydrated.order.cogs_minor);

        stmts.push(build_insert_order_stmt(&hydrated.order, secrets));
        append_versioned_children_stmts(&mut stmts, &hydrated, 1, now_ms)?;
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &oid,
            ctx,
            "ORDER_CREATED",
            &format!("Order '{}' placed ({})", hydrated.order.display_id, hydrated.order.payment_mode),
            Map::new(),
            now_ms,
        ));
        created_order_ids.push(oid);
    }

    let primary_order_id = created_order_ids.first().cloned();
    let ev = DomainEvent::OrderGroupCreated {
        shop_id: ctx.shop_id.clone(),
        order_group_id: group_id.clone(),
        order_count: u32::try_from(created_order_ids.len()).unwrap_or(0),
        total_minor: Paise(readiness.payable_total_minor),
        currency: cart.cart.currency_code,
    };
    let mut mutation = OutboxMutation::named(
        "order_group.created",
        serde_json::json!({
            "shop_id": ctx.shop_id,
            "order_group_id": group_id,
            "order_ids": created_order_ids,
        }),
    );
    mutation = mutation.with_event(ev);
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;

    CartModuleService::finalize_cart_completed_occ(
        store,
        sink,
        ctx,
        &input.cart_id,
        input.expected_cart_version,
        primary_order_id.clone(),
        Some(group_id.clone()),
        claim.lock_owner_token.as_deref(),
        now_ms,
    )
    .await?;

    if let (Some(col_id), Some(oid)) = (&input.payment_collection_id, &primary_order_id)
        && table_exists(store, "payment_collections").await?
        && let Some(col) = PaymentRepository::find_collection_by_id(store, &ctx.shop_id, col_id).await?
    {
        let _ = PaymentModuleService::attach_order_to_collection(
            store, sink, ctx, col_id, col.version, oid, now_ms,
        )
        .await?;
    }

    if let Some(ref oid) = primary_order_id
        && !input.reservation_ids.is_empty()
        && table_exists(store, "reservation_items").await?
    {
        for (res_id, res_ver) in &input.reservation_ids {
            let _ = InventoryService::attach_order_to_reservation(
                store, sink, ctx, res_id, *res_ver, oid, now_ms,
            )
            .await?;
        }
    }

    OrderRepository::hydrate_order_group(store, &ctx.shop_id, &group_id)
        .await?
        .ok_or_else(|| not_found_err("order_group", group_id.to_string()))
}
