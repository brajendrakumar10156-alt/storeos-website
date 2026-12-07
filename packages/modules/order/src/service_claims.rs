//! `OrderClaim` flow (`Replace` write-off keeping original payable intact vs `Refund`
//! credit + dispute-adjusted headroom) (`storeos-order`).

use crate::engine_totals::redecorate_order_totals;
use crate::engine_totals_credit::{
    validate_refund_method_policy, validate_return_or_claim_refund_settlement,
};
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::CreateOrderClaimInput;
use crate::models::{OrderCreditLineDto, OrderCreditLineKind, OrderTransactionDto};
use crate::models_ops::{
    OrderClaimDto, OrderClaimStatus, OrderClaimType, ReturnRefundMethod,
};
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_ledger_sql_ext::{build_credit_line_stmt, build_transaction_stmt};
use crate::service_shared::{
    allocate_display_id, available_returnable_qty, calc_proportion_minor, commit_order_occ_batch,
    ensure_storefront_owner, guard_order_entity_write, occ_timeline_changes_guard,
    require_hydrated_order, timeline_stmt,
};
use serde_json::{json, Map};
use storeos_cart::decoders::{opt_i64_sql, opt_str_sql};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, OrderClaimId, OrderClaimImageId, OrderClaimItemId, OrderCreditLineId,
    OrderTransactionId, Paise, RequestContext,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_write, sanitize_b2_object_key,
    validate_clean_metadata, OutboxMutation,
};
use storeos_store::SequenceDocType;

pub struct OrderClaimsService;

impl OrderClaimsService {
    pub async fn create_claim(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateOrderClaimInput,
        now_ms: i64,
    ) -> Result<OrderClaimDto, EngineError> {
        guard_order_entity_write(ctx, "store_order_claim", "order_claim", "create")?;
        if input.items.is_empty() {
            return Err(val_err("EMPTY_CLAIM_ITEMS", "Claim requires at least 1 item"));
        }
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_CLAIM_METADATA")?;

        let hydrated = require_hydrated_order(store, &ctx.shop_id, &input.order_id).await?;
        ensure_storefront_owner(ctx, hydrated.order.customer_id.as_ref())?;
        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        if input.claim_type == OrderClaimType::Refund {
            validate_refund_method_policy(&hydrated, &policy, input.refund_method)?;
        }

        let clean_video = match input
            .unboxing_video_b2_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(k) => Some(sanitize_b2_object_key(k)?),
            None if policy.require_unboxing_video => {
                return Err(val_err(
                    "UNBOXING_VIDEO_REQUIRED",
                    "Store policy requires unboxing video proof for claims",
                ));
            }
            None => None,
        };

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

        let mut stmts = Vec::new();
        let mut child_stmts = Vec::new();
        let mut prov_refund: i64 = 0;

        for ci in &input.items {
            if ci.quantity <= 0 {
                return Err(val_err("INVALID_CLAIM_QTY", "Claim item quantity must be > 0"));
            }
            let ord_item = hydrated
                .items
                .iter()
                .find(|i| i.order_item_id == ci.order_item_id)
                .ok_or_else(|| conflict_err("Claimed item not found in order"))?;
            let avail = available_returnable_qty(ord_item);
            if !ci.is_additional_item && ci.quantity > avail {
                return Err(val_err(
                    "CLAIM_QTY_EXCEEDED",
                    format!("Claim qty {} exceeds available qty {avail}", ci.quantity),
                ));
            }
            if input.claim_type == OrderClaimType::Refund {
                prov_refund = prov_refund.saturating_add(calc_proportion_minor(
                    ord_item.totals.total_minor,
                    ord_item.quantity,
                    ci.quantity,
                ));
            }

            let c_item_id = OrderClaimItemId::new();
            child_stmts.push(SqlStmt::new(
                "INSERT INTO order_claim_items (
                    id, shop_id, claim_id, order_id, item_id, reason, quantity,
                    is_additional_item, unit_price_minor, note, metadata_json, created_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '{}', ?)",
                vec![
                    (&c_item_id).into(),
                    (&ctx.shop_id).into(),
                    (&claim_id).into(),
                    (&input.order_id).into(),
                    (&ci.order_item_id).into(),
                    ci.reason.to_string().into(),
                    ci.quantity.into(),
                    ci.is_additional_item.into(),
                    opt_i64_sql(ci.unit_price_minor),
                    opt_str_sql(ci.note.as_deref()),
                    now_ms.into(),
                ],
            ));

            for key in &ci.evidence_b2_keys {
                let safe_key = sanitize_b2_object_key(key)?;
                let img_id = OrderClaimImageId::new();
                child_stmts.push(SqlStmt::new(
                    "INSERT INTO order_claim_images (
                        id, shop_id, claim_item_id, b2_object_key, url, metadata_json, created_at_ms, deleted_at_ms
                     ) VALUES (?, ?, ?, ?, NULL, '{}', ?, NULL)",
                    vec![
                        (&img_id).into(),
                        (&ctx.shop_id).into(),
                        (&c_item_id).into(),
                        safe_key.into(),
                        now_ms.into(),
                    ],
                ));
            }
        }

        let actor = actor_label_for_audit(&ctx.actor);
        stmts.push(SqlStmt::new(
            "INSERT INTO order_claims (
                id, shop_id, order_id, order_version, display_id, customer_id, claim_type, status,
                refund_method, refund_amount_minor, unboxing_video_b2_key, no_notification,
                created_by, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, 'OPEN', ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&claim_id).into(),
                (&ctx.shop_id).into(),
                (&input.order_id).into(),
                hydrated.order.ledger_version.into(),
                display_id.clone().into(),
                opt_str_sql(hydrated.order.customer_id.as_ref().map(|v| v.as_str())),
                input.claim_type.to_string().into(),
                input.refund_method.to_string().into(),
                prov_refund.into(),
                opt_str_sql(clean_video.as_deref()),
                input.no_notification.into(),
                actor.into(),
                OrderRepository::serialize_map(&input.metadata).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        stmts.extend(child_stmts);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &input.order_id,
            ctx,
            "CLAIM_CREATED",
            &format!("Claim '{display_id}' opened ({})", input.claim_type),
            Map::new(),
            now_ms,
        ));
        let mut mutation = OutboxMutation::named(
            "order_claim.created",
            json!({ "claim_id": claim_id, "order_id": input.order_id, "claim_type": input.claim_type }),
        );
        mutation = mutation.with_event(DomainEvent::OrderClaimCreated {
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id,
            claim_id: claim_id.clone(),
            claim_type: input.claim_type.to_string(),
        });
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        OrderOpsRepository::find_claim_by_id(store, &ctx.shop_id, &claim_id)
            .await?
            .ok_or_else(|| not_found_err("order_claim", claim_id.to_string()))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn review_claim_outcome(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        claim_id: &OrderClaimId,
        expected_version: i64,
        approve: bool,
        override_refund_minor: Option<i64>,
        now_ms: i64,
    ) -> Result<OrderClaimDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "order_claim", "update")
            .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
        let claim = OrderOpsRepository::find_claim_by_id(store, &ctx.shop_id, claim_id)
            .await?
            .ok_or_else(|| not_found_err("order_claim", claim_id.to_string()))?;
        if claim.version != expected_version {
            return Err(conflict_err("Claim version mismatch on review"));
        }
        if !matches!(claim.status, OrderClaimStatus::Open | OrderClaimStatus::Requested) {
            return Err(conflict_err("Claim has already been finalized"));
        }

        let mut hydrated = require_hydrated_order(store, &ctx.shop_id, &claim.order_id).await?;
        let mut stmts = Vec::new();
        let next_st = if !approve {
            OrderClaimStatus::Rejected
        } else {
            match claim.claim_type {
                OrderClaimType::Replace => {
                    // Option A: Write off damaged qty without reducing original customer payable total.
                    for ci in &claim.items {
                        if let Some(ord_item) = hydrated.items.iter_mut().find(|i| i.order_item_id == ci.item_id) {
                            ord_item.written_off_quantity += ci.quantity;
                            stmts.push(SqlStmt::new(
                                "UPDATE order_items SET written_off_quantity = ?, updated_at_ms = ?
                                 WHERE shop_id = ? AND id = ? AND order_id = ? AND version = ?",
                                vec![
                                    ord_item.written_off_quantity.into(),
                                    now_ms.into(),
                                    (&ctx.shop_id).into(),
                                    (&ord_item.order_item_id).into(),
                                    (&claim.order_id).into(),
                                    hydrated.order.ledger_version.into(),
                                ],
                            ));
                        }
                    }
                    OrderClaimStatus::Replaced
                }
                OrderClaimType::Refund => {
                    let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
                    if !policy.refund_enabled {
                        return Err(val_err("REFUNDS_DISABLED", "Refunds are disabled by store policy"));
                    }
                    let ref_amt = override_refund_minor.unwrap_or(claim.refund_amount_minor);
                    if ref_amt <= 0 {
                        return Err(val_err("ZERO_CLAIM_REFUND", "Claim refund amount must be positive"));
                    }
                    Paise(ref_amt).validate_d1_safe()?;
                    validate_return_or_claim_refund_settlement(
                        &hydrated,
                        &policy,
                        claim.refund_method,
                        ref_amt,
                    )?;
                    let mut claim_meta = Map::new();
                    claim_meta.insert("is_return_refund".to_string(), json!(true));
                    claim_meta.insert("refund_method".to_string(), json!(claim.refund_method.to_string()));
                    let cl = OrderCreditLineDto {
                        id: OrderCreditLineId::new(),
                        shop_id: ctx.shop_id.clone(),
                        order_id: claim.order_id.clone(),
                        version: hydrated.order.ledger_version,
                        kind: if claim.refund_method == ReturnRefundMethod::StoreCredit {
                            OrderCreditLineKind::StoreCredit
                        } else {
                            OrderCreditLineKind::RefundCredit
                        },
                        reference: Some(claim.display_id.clone()),
                        reference_id: Some(claim.id.to_string()),
                        amount_minor: ref_amt,
                        note: Some("Claim Refund approved".to_string()),
                        metadata: claim_meta,
                        created_at_ms: now_ms,
                    };
                    stmts.push(build_credit_line_stmt(&cl, &cl.id, cl.version, now_ms));
                    hydrated.credit_lines.push(cl);

                    if claim.refund_method == ReturnRefundMethod::OriginalPayment {
                        let tx = OrderTransactionDto {
                            id: OrderTransactionId::new(),
                            shop_id: ctx.shop_id.clone(),
                            order_id: claim.order_id.clone(),
                            version: hydrated.order.ledger_version,
                            amount_minor: -ref_amt,
                            currency_code: hydrated.order.currency_code,
                            reference: Some("CLAIM_REFUND".to_string()),
                            reference_id: Some(claim.id.to_string()),
                            return_id: claim.return_id.clone(),
                            claim_id: Some(claim.id.clone()),
                            exchange_id: None,
                            payment_collection_id: None,
                            is_dispute_hold: false,
                            note: Some("Claim Refund settled".to_string()),
                            metadata: Map::new(),
                            created_at_ms: now_ms,
                        };
                        stmts.push(build_transaction_stmt(&tx, &tx.id, tx.version, now_ms));
                        hydrated.transactions.push(tx);
                    }
                    OrderClaimStatus::Refunded
                }
            }
        };

        redecorate_order_totals(&mut hydrated)?;
        stmts.push(SqlStmt::new(
            "UPDATE order_claims SET status = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_st.to_string().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                claim_id.into(),
                expected_version.into(),
            ],
        ));
        stmts.push(occ_timeline_changes_guard());
        stmts.push(OrderRepository::build_summary_upsert_stmt(
            &ctx.shop_id,
            &claim.order_id,
            hydrated.order.ledger_version,
            &hydrated.summary,
            now_ms,
        )?);
        stmts.push(timeline_stmt(
            &ctx.shop_id,
            &claim.order_id,
            ctx,
            "CLAIM_REVIEWED",
            &format!("Claim '{}' resolved as {next_st}", claim.display_id),
            Map::new(),
            now_ms,
        ));
        commit_order_occ_batch(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("order_claim.reviewed", json!({ "claim_id": claim_id, "status": next_st })),
            now_ms,
            "Claim version conflict on review",
        )
        .await?;
        OrderOpsRepository::find_claim_by_id(store, &ctx.shop_id, claim_id)
            .await?
            .ok_or_else(|| not_found_err("order_claim", claim_id.to_string()))
    }
}
