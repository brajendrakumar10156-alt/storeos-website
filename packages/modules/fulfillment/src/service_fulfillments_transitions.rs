//! Fulfillment FSM transition (with POD coords & `RtoEscalated` outbox) and seller-scoped cancel.

use crate::engine_fsm::{
    assert_can_cancel_fulfillment, assert_can_transition_fulfillment, has_active_eway_bill,
};
use crate::errors::{ensure_occ_updated, occ_abort_fulfillment_stmt};
use crate::models::{FulfillmentDto, FulfillmentStatus};
use crate::models_inputs::MarkFulfillmentTransitionInput;
use crate::providers_builtin::resolve_fulfillment_provider;
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::validators::validate_carrier_endpoint_url;
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    EngineError, FulfillmentId, OutboxEventId, RequestContext, SellerId, TrackingEventId,
};
use storeos_mod_common::{actor_label_for_audit, commit_with_outbox, guard_write, OutboxMutation};
use storeos_stock_location::geo_ops::CoordE7;

impl FulfillmentLifecycleService {
    pub async fn transition_fulfillment(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: MarkFulfillmentTransitionInput,
        now_ms: i64,
    ) -> Result<FulfillmentDto, EngineError> {
        Self::transition_fulfillment_for_seller(store, sink, ctx, None, input, now_ms).await
    }

    pub async fn transition_fulfillment_for_seller(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        input: MarkFulfillmentTransitionInput,
        now_ms: i64,
    ) -> Result<FulfillmentDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "update")?;
        if let Some(ref url) = input.pod_photo_url {
            validate_carrier_endpoint_url(url)?;
        }
        match (input.pod_lat_e7, input.pod_lng_e7) {
            (Some(lat), Some(lng)) => {
                CoordE7::new(lat, lng)?;
            }
            (Some(_), None) | (None, Some(_)) => {
                return Err(EngineError::Validation {
                    code: "INVALID_POD_COORDS",
                    message: "pod_lat_e7 and pod_lng_e7 must be provided together".to_string(),
                });
            }
            (None, None) => {}
        }

        let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, &input.fulfillment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: input.fulfillment_id.to_string(),
            })?;
        FulfillmentAnomalyService::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            caller_seller_id,
        )?;

        let all_packed = !input.require_full_pack_before_ship
            || ful.items.iter().all(|i| i.packed_quantity >= i.quantity);
        assert_can_transition_fulfillment(
            ful.status,
            input.next_status,
            ful.workflow_mode,
            ful.is_return,
            all_packed,
            ful.eway_status.as_deref(),
        )?;

        let packed_at = matches!(input.next_status, FulfillmentStatus::Packed)
            .then_some(now_ms)
            .or(ful.packed_at_ms);
        let shipped_at = matches!(
            input.next_status,
            FulfillmentStatus::PickedUp | FulfillmentStatus::InTransit
        )
        .then_some(now_ms)
        .or(ful.shipped_at_ms);
        let delivered_at = matches!(input.next_status, FulfillmentStatus::Delivered)
            .then_some(now_ms)
            .or(ful.delivered_at_ms);
        let canceled_at = matches!(input.next_status, FulfillmentStatus::Canceled)
            .then_some(now_ms)
            .or(ful.canceled_at_ms);
        let rto_init_at = matches!(input.next_status, FulfillmentStatus::RtoInitiated)
            .then_some(now_ms)
            .or(ful.rto_initiated_at_ms);

        let awb_ref = ful.awb_number.as_deref().unwrap_or(ful.id.as_str()).to_string();
        let tid = TrackingEventId::new();
        let dedup_hash = sha256_hex(
            format!("fsm|{}|{}|{}|{}", ful.id, input.next_status.as_str(), ful.version, now_ms)
                .as_bytes(),
        );
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE fulfillments SET fulfillment_status = ?, tracking_status = ?, packed_at_ms = ?, shipped_at_ms = ?, delivered_at_ms = ?, canceled_at_ms = ?, rto_initiated_at_ms = ?, marked_shipped_by = COALESCE(marked_shipped_by, ?), delivery_otp_verified = ?, pod_signature_ref = COALESCE(?, pod_signature_ref), pod_photo_url = COALESCE(?, pod_photo_url), version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    input.next_status.as_str().into(),
                    input.next_status.as_str().into(),
                    packed_at.map(Into::into).unwrap_or(SqlValue::Null),
                    shipped_at.map(Into::into).unwrap_or(SqlValue::Null),
                    delivered_at.map(Into::into).unwrap_or(SqlValue::Null),
                    canceled_at.map(Into::into).unwrap_or(SqlValue::Null),
                    rto_init_at.map(Into::into).unwrap_or(SqlValue::Null),
                    actor_label_for_audit(&ctx.actor).into(),
                    SqlValue::Bool(input.delivery_otp_verified || ful.delivery_otp_verified),
                    input.pod_signature_ref.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.pod_photo_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            ),
            occ_abort_fulfillment_stmt(),
            SqlStmt::new(
                "INSERT INTO shipment_tracking_events (id, shop_id, fulfillment_id, awb_number, dedup_hash, status_code, status_label, location_city, hub_name, remarks, is_return, delivery_otp_verified, pod_photo_url, pod_signature_ref, pod_lat_e7, pod_lng_e7, event_time_ms, created_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, '', '', 'Lifecycle transition', ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    (&tid).into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    awb_ref.clone().into(),
                    dedup_hash.into(),
                    input.next_status.as_str().into(),
                    input.next_status.as_str().into(),
                    SqlValue::Bool(ful.is_return),
                    SqlValue::Bool(input.delivery_otp_verified),
                    input.pod_photo_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.pod_signature_ref.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.pod_lat_e7.map(Into::into).unwrap_or(SqlValue::Null),
                    input.pod_lng_e7.map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ),
        ];

        let mut extra_envelopes: Vec<DomainEventEnvelope> = Vec::new();
        if matches!(input.next_status, FulfillmentStatus::Delivered) && !ful.is_return {
            let env = DomainEventEnvelope::new(
                DomainEvent::ShipmentDelivered {
                    shop_id: ctx.shop_id.clone(),
                    fulfillment_id: ful.id.clone(),
                    order_id: ful.order_id.clone(),
                    collectable_cod_minor: ful.collectable_cod_minor,
                },
                ctx.event_group_id.clone(),
                now_ms,
            );
            stmts.push(env.to_outbox_record(OutboxEventId::new())?.into_insert_stmt());
            extra_envelopes.push(env);
        } else if matches!(input.next_status, FulfillmentStatus::RtoInitiated) {
            let attempt_no = FulfillmentTrackingV2Repository::max_ndr_attempt_no(
                store, &ctx.shop_id, &ful.id,
            )
            .await?;
            let env = DomainEventEnvelope::new(
                DomainEvent::RtoEscalated {
                    shop_id: ctx.shop_id.clone(),
                    fulfillment_id: ful.id.clone(),
                    order_id: ful.order_id.clone(),
                    attempt_no,
                    reason_code: "RTO_INITIATED".to_string(),
                },
                ctx.event_group_id.clone(),
                now_ms,
            );
            stmts.push(env.to_outbox_record(OutboxEventId::new())?.into_insert_stmt());
            extra_envelopes.push(env);
        }

        let primary_ev = DomainEvent::ShipmentStatusUpdated {
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: ful.id.clone(),
            awb_number: awb_ref,
            status: input.next_status.as_str().to_string(),
        };
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::from_event(primary_ev)?,
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        if !ctx.resiliency.prevent_release_events {
            for env in extra_envelopes {
                sink.publish(env).await?;
            }
        }
        FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, &ful.id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: ful.id.to_string(),
            })
    }

    pub async fn cancel_fulfillment(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        fulfillment_id: &FulfillmentId,
        now_ms: i64,
    ) -> Result<FulfillmentDto, EngineError> {
        Self::cancel_fulfillment_for_seller(store, ctx, None, fulfillment_id, now_ms).await
    }

    pub async fn cancel_fulfillment_for_seller(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        fulfillment_id: &FulfillmentId,
        now_ms: i64,
    ) -> Result<FulfillmentDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "update")?;
        let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fulfillment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: fulfillment_id.to_string(),
            })?;
        FulfillmentAnomalyService::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            caller_seller_id,
        )?;
        if matches!(ful.status, FulfillmentStatus::Canceled) {
            return Ok(ful);
        }
        assert_can_cancel_fulfillment(ful.status, ful.eway_status.as_deref())?;
        let provider = resolve_fulfillment_provider(&ful.provider_id)?;
        let updated_data: Value = provider.cancel_fulfillment(&ful.data).await?;
        let data_s =
            serde_json::to_string(&updated_data).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let _ = has_active_eway_bill(ful.eway_status.as_deref());
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE fulfillments SET fulfillment_status = 'CANCELED', tracking_status = 'CANCELED', pickup_manifest_id = NULL, canceled_at_ms = ?, data_json = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    now_ms.into(),
                    data_s.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            )])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;

        FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fulfillment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: fulfillment_id.to_string(),
            })
    }
}
