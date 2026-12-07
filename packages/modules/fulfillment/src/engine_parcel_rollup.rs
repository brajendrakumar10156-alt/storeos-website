//! Multi-parcel scan progress, canceled/digital exclusion terminal rollup & tracking correction.

use crate::engine_fsm::normalize_tracking_status;
use crate::errors::{ensure_occ_updated, occ_abort_fulfillment_stmt, occ_abort_parcel_stmt};
use crate::models::FulfillmentStatus;
use crate::models_logistics::FulfillmentParcelDto;
use crate::models_tracking_v2::{FulfillmentParcelStatus, FulfillmentParcelV2Dto, ParcelScanResult};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::validators::validate_awb;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    EngineError, FulfillmentId, FulfillmentParcelId, OutboxEventId, RequestContext, SellerId,
};
use storeos_mod_common::{commit_with_outbox, guard_write, OutboxMutation};

pub struct ParcelRollupService;

pub fn map_status_to_parcel_status(status: FulfillmentStatus) -> FulfillmentParcelStatus {
    match status {
        FulfillmentStatus::Pending
        | FulfillmentStatus::Picking
        | FulfillmentStatus::Packing
        | FulfillmentStatus::Packed
        | FulfillmentStatus::Manifested => FulfillmentParcelStatus::Pending,
        FulfillmentStatus::PickedUp => FulfillmentParcelStatus::PickedUp,
        FulfillmentStatus::InTransit => FulfillmentParcelStatus::InTransit,
        FulfillmentStatus::ReachedHub => FulfillmentParcelStatus::ReachedHub,
        FulfillmentStatus::OutForDelivery => FulfillmentParcelStatus::OutForDelivery,
        FulfillmentStatus::NdrPending | FulfillmentStatus::DeliveryAttemptFailed => {
            FulfillmentParcelStatus::NdrPending
        }
        FulfillmentStatus::Delivered => FulfillmentParcelStatus::Delivered,
        FulfillmentStatus::RtoInitiated => FulfillmentParcelStatus::RtoInitiated,
        FulfillmentStatus::RtoInTransit => FulfillmentParcelStatus::RtoInTransit,
        FulfillmentStatus::RtoDelivered => FulfillmentParcelStatus::RtoDelivered,
        FulfillmentStatus::Canceled => FulfillmentParcelStatus::Canceled,
    }
}

/// Evaluates whether all active (non-canceled) boxes have converged on a terminal outcome.
pub fn evaluate_parent_rollup(parcels: &[FulfillmentParcelV2Dto]) -> Option<FulfillmentStatus> {
    if parcels.is_empty() {
        return None;
    }
    let active: Vec<&FulfillmentParcelV2Dto> = parcels
        .iter()
        .filter(|p| p.parcel_status != FulfillmentParcelStatus::Canceled)
        .collect();
    if active.is_empty() {
        return Some(FulfillmentStatus::Canceled);
    }
    if active
        .iter()
        .all(|p| p.parcel_status == FulfillmentParcelStatus::Delivered)
    {
        return Some(FulfillmentStatus::Delivered);
    }
    if active
        .iter()
        .all(|p| p.parcel_status == FulfillmentParcelStatus::RtoDelivered)
    {
        return Some(FulfillmentStatus::RtoDelivered);
    }
    None
}

impl ParcelRollupService {
    pub async fn record_parcel_scan(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        awb_or_parcel: &str,
        status_code: &str,
        event_time_ms: i64,
        now_ms: i64,
    ) -> Result<ParcelScanResult, EngineError> {
        Self::record_parcel_scan_for_seller(
            store,
            sink,
            ctx,
            None,
            awb_or_parcel,
            status_code,
            event_time_ms,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_parcel_scan_for_seller(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        awb_or_parcel: &str,
        status_code: &str,
        event_time_ms: i64,
        now_ms: i64,
    ) -> Result<ParcelScanResult, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "update")?;
        let awb = validate_awb(awb_or_parcel)?;
        let norm_status = normalize_tracking_status(status_code)?;
        let next_parcel_status = map_status_to_parcel_status(norm_status);

        let (ful, matched_pid) =
            FulfillmentOpsRepository::find_fulfillment_by_awb_or_parcel(store, &ctx.shop_id, &awb)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "fulfillment_awb".into(),
                    id: awb.clone(),
                })?;
        FulfillmentAnomalyService::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            caller_seller_id,
        )?;

        let mut parcels =
            FulfillmentTrackingV2Repository::list_parcels_v2(store, &ctx.shop_id, &ful.id).await?;
        let idx = parcels
            .iter()
            .position(|p| Some(&p.parcel.id) == matched_pid.as_ref())
            .or_else(|| {
                parcels
                    .iter()
                    .position(|p| p.parcel.tracking_number.as_deref() == Some(awb.as_str()))
            })
            .or_else(|| {
                parcels
                    .iter()
                    .position(|p| p.parcel_status != FulfillmentParcelStatus::Canceled)
            })
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment_parcel".into(),
                id: ful.id.to_string(),
            })?;

        let target = parcels.get_mut(idx).ok_or_else(|| EngineError::NotFound {
            entity: "fulfillment_parcel".into(),
            id: ful.id.to_string(),
        })?;
        if target.parcel_status.is_terminal() && target.parcel_status != next_parcel_status {
            return Err(EngineError::InvalidStateTransition {
                entity: "fulfillment_parcel",
                from: target.parcel_status.as_str().to_string(),
                to: next_parcel_status.as_str().to_string(),
            });
        }
        let pid = target.parcel.id.clone();
        target.parcel_status = next_parcel_status;
        if next_parcel_status == FulfillmentParcelStatus::Delivered {
            target.delivered_at_ms = target.delivered_at_ms.or(Some(event_time_ms));
        } else if next_parcel_status == FulfillmentParcelStatus::RtoDelivered {
            target.rto_delivered_at_ms = target.rto_delivered_at_ms.or(Some(event_time_ms));
        } else if next_parcel_status == FulfillmentParcelStatus::Canceled {
            target.canceled_at_ms = target.canceled_at_ms.or(Some(event_time_ms));
        }

        let dlvd_ms = target.delivered_at_ms;
        let rto_ms = target.rto_delivered_at_ms;
        let canc_ms = target.canceled_at_ms;
        let rolled = if ful.requires_shipping {
            evaluate_parent_rollup(&parcels)
        } else {
            None
        };

        let parcel_upd_idx = 0usize;
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE fulfillment_parcels SET parcel_status = ?, delivered_at_ms = ?, rto_delivered_at_ms = ?, canceled_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    next_parcel_status.as_str().into(),
                    dlvd_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    rto_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    canc_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    (&ctx.shop_id).into(),
                    (&pid).into(),
                ],
            ),
            occ_abort_parcel_stmt(),
        ];

        let mut extra_dlvd: Option<DomainEventEnvelope> = None;
        let mut ful_upd_idx: Option<usize> = None;
        if let Some(parent_term) = rolled
            && ful.status != parent_term
        {
            let p_dlvd = if parent_term == FulfillmentStatus::Delivered {
                ful.delivered_at_ms.or(Some(event_time_ms))
            } else {
                ful.delivered_at_ms
            };
            let p_rto = if parent_term == FulfillmentStatus::RtoDelivered {
                ful.rto_delivered_at_ms.or(Some(event_time_ms))
            } else {
                ful.rto_delivered_at_ms
            };
            let p_canc = if parent_term == FulfillmentStatus::Canceled {
                ful.canceled_at_ms.or(Some(event_time_ms))
            } else {
                ful.canceled_at_ms
            };
            ful_upd_idx = Some(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE fulfillments SET fulfillment_status = ?, tracking_status = ?, delivered_at_ms = ?, rto_delivered_at_ms = ?, canceled_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    parent_term.as_str().into(),
                    parent_term.as_str().into(),
                    p_dlvd.map(Into::into).unwrap_or(SqlValue::Null),
                    p_rto.map(Into::into).unwrap_or(SqlValue::Null),
                    p_canc.map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            ));
            stmts.push(occ_abort_fulfillment_stmt());
            if parent_term == FulfillmentStatus::Delivered && !ful.is_return {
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
                extra_dlvd = Some(env);
            }
        }

        let status_ev = DomainEvent::ShipmentStatusUpdated {
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: ful.id.clone(),
            awb_number: ful.awb_number.unwrap_or(awb),
            status: rolled.unwrap_or(ful.status).as_str().to_string(),
        };
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::from_event(status_ev)?,
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.get(parcel_upd_idx).map_or(0, |r| r.rows_affected), "fulfillment_parcel", pid.as_str())?;
        if let Some(idx) = ful_upd_idx {
            ensure_occ_updated(res.get(idx).map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        }
        if !ctx.resiliency.prevent_release_events
            && let Some(env) = extra_dlvd
        {
            sink.publish(env).await?;
        }

        Ok(ParcelScanResult {
            fulfillment_id: ful.id,
            parcel_id: pid,
            parcel_status: next_parcel_status,
            parent_rolled_to_terminal: rolled,
        })
    }

    pub async fn correct_parcel_tracking_number(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        fulfillment_id: &FulfillmentId,
        parcel_id: &FulfillmentParcelId,
        new_tracking_number: &str,
        now_ms: i64,
    ) -> Result<FulfillmentParcelV2Dto, EngineError> {
        Self::correct_parcel_tracking_number_for_seller(
            store,
            ctx,
            None,
            fulfillment_id,
            parcel_id,
            new_tracking_number,
            now_ms,
        )
        .await
    }

    pub async fn correct_parcel_tracking_number_for_seller(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        fulfillment_id: &FulfillmentId,
        parcel_id: &FulfillmentParcelId,
        new_tracking_number: &str,
        _now_ms: i64,
    ) -> Result<FulfillmentParcelV2Dto, EngineError> {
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
        let clean_awb = validate_awb(new_tracking_number)?;
        let parcels =
            FulfillmentTrackingV2Repository::list_parcels_v2(store, &ctx.shop_id, fulfillment_id)
                .await?;
        let current = parcels
            .into_iter()
            .find(|p| &p.parcel.id == parcel_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment_parcel".into(),
                id: parcel_id.to_string(),
            })?;
        if current.parcel_status.is_terminal() {
            return Err(EngineError::InvalidStateTransition {
                entity: "fulfillment_parcel",
                from: current.parcel_status.as_str().to_string(),
                to: "TRACKING_CORRECTION".to_string(),
            });
        }
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE fulfillment_parcels SET tracking_number = ?, parcel_status = 'PENDING', delivered_at_ms = NULL, rto_delivered_at_ms = NULL
                 WHERE shop_id = ? AND fulfillment_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    clean_awb.clone().into(),
                    (&ctx.shop_id).into(),
                    fulfillment_id.into(),
                    parcel_id.into(),
                ],
            )])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment_parcel", parcel_id.as_str())?;
        Ok(FulfillmentParcelV2Dto {
            parcel: FulfillmentParcelDto {
                tracking_number: Some(clean_awb),
                ..current.parcel
            },
            parcel_status: FulfillmentParcelStatus::Pending,
            delivered_at_ms: None,
            rto_delivered_at_ms: None,
            canceled_at_ms: current.canceled_at_ms,
        })
    }
}
