//! SQL statement builders, validation & multi-parcel rollup helpers for `webhooks_ingest.rs`.

use crate::engine_parcel_rollup::{evaluate_parent_rollup, map_status_to_parcel_status};
use crate::errors::{ensure_occ_updated, occ_abort_parcel_stmt};
use crate::models::{FulfillmentDto, FulfillmentStatus};
use crate::models_tracking_v2::{
    FulfillmentParcelStatus, NormalizedWebhookScan, ScanAnomalyKind,
};
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::validators::validate_carrier_endpoint_url;
use crate::webhooks::IngestCourierWebhookOutcome;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{
    EngineError, FulfillmentId, FulfillmentParcelId, OutboxEventId, RequestContext, ScopedKey,
    ShopId, TrackingEventId, UlidId,
};
use storeos_mod_common::{commit_with_outbox, OutboxMutation};
use storeos_stock_location::geo_ops::{CoordE7, MAX_LAT_E7, MAX_LNG_E7, MIN_LAT_E7, MIN_LNG_E7};

pub(crate) fn validate_scan_media_and_coords(scan: &NormalizedWebhookScan) -> Result<(), EngineError> {
    if let Some(ref url) = scan.pod_photo_url {
        validate_carrier_endpoint_url(url)?;
    }
    if let Some(ref url) = scan.qc_image_url {
        validate_carrier_endpoint_url(url)?;
    }
    match (scan.pod_lat_e7, scan.pod_lng_e7) {
        (Some(lat), Some(lng)) => {
            CoordE7::new(lat, lng)?;
        }
        (Some(lat), None) => {
            if !(MIN_LAT_E7..=MAX_LAT_E7).contains(&lat) {
                return Err(EngineError::Validation {
                    code: "INVALID_COORD_E7",
                    message: format!("pod_lat_e7 {lat} out of bounds"),
                });
            }
        }
        (None, Some(lng)) => {
            if !(MIN_LNG_E7..=MAX_LNG_E7).contains(&lng) {
                return Err(EngineError::Validation {
                    code: "INVALID_COORD_E7",
                    message: format!("pod_lng_e7 {lng} out of bounds"),
                });
            }
        }
        (None, None) => {}
    }
    Ok(())
}

pub(crate) enum ParcelUpdatePlan {
    Updated {
        effective_status: FulfillmentStatus,
        parcel_upd_idx: usize,
    },
    TerminalParcelConflict {
        parcel_status: FulfillmentParcelStatus,
        scan_parcel_status: FulfillmentParcelStatus,
    },
}

pub(crate) async fn resolve_multi_parcel_pid(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    fulfillment_id: &FulfillmentId,
    matched_pid: Option<FulfillmentParcelId>,
    awb: &str,
) -> Result<Option<FulfillmentParcelId>, EngineError> {
    if matched_pid.is_some() {
        return Ok(matched_pid);
    }
    let parcels =
        FulfillmentTrackingV2Repository::list_parcels_v2(store, shop_id, fulfillment_id).await?;
    let active_count = parcels
        .iter()
        .filter(|p| p.parcel_status != FulfillmentParcelStatus::Canceled)
        .count();
    if active_count <= 1 {
        return Ok(None);
    }
    Ok(parcels
        .iter()
        .find(|p| p.parcel.tracking_number.as_deref() == Some(awb))
        .map(|p| p.parcel.id.clone()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn append_parcel_update_stmts(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    ful: &FulfillmentDto,
    pid: &FulfillmentParcelId,
    scan_status: FulfillmentStatus,
    scan: &NormalizedWebhookScan,
    stmts: &mut Vec<SqlStmt>,
) -> Result<ParcelUpdatePlan, EngineError> {
    let mut parcels =
        FulfillmentTrackingV2Repository::list_parcels_v2(store, &ctx.shop_id, &ful.id).await?;
    let p_status = map_status_to_parcel_status(scan_status);
    if let Some(target) = parcels.iter_mut().find(|p| &p.parcel.id == pid) {
        if target.parcel_status.is_terminal() && target.parcel_status != p_status {
            return Ok(ParcelUpdatePlan::TerminalParcelConflict {
                parcel_status: target.parcel_status,
                scan_parcel_status: p_status,
            });
        }
        target.parcel_status = p_status;
    }
    let dlvd = if p_status == FulfillmentParcelStatus::Delivered {
        Some(scan.event_time_ms)
    } else {
        None
    };
    let rto = if p_status == FulfillmentParcelStatus::RtoDelivered {
        Some(scan.event_time_ms)
    } else {
        None
    };
    let canc = if p_status == FulfillmentParcelStatus::Canceled {
        Some(scan.event_time_ms)
    } else {
        None
    };
    let parcel_upd_idx = stmts.len();
    stmts.push(SqlStmt::new(
        "UPDATE fulfillment_parcels SET parcel_status = ?, delivered_at_ms = COALESCE(delivered_at_ms, ?), rto_delivered_at_ms = COALESCE(rto_delivered_at_ms, ?), canceled_at_ms = COALESCE(canceled_at_ms, ?)
         WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
        vec![
            p_status.as_str().into(),
            dlvd.map(Into::into).unwrap_or(SqlValue::Null),
            rto.map(Into::into).unwrap_or(SqlValue::Null),
            canc.map(Into::into).unwrap_or(SqlValue::Null),
            (&ctx.shop_id).into(),
            pid.into(),
        ],
    ));
    stmts.push(occ_abort_parcel_stmt());
    let effective_status = if !ful.requires_shipping {
        scan_status
    } else if let Some(term) = evaluate_parent_rollup(&parcels) {
        term
    } else if matches!(
        scan_status,
        FulfillmentStatus::Delivered | FulfillmentStatus::RtoDelivered | FulfillmentStatus::Canceled
    ) {
        FulfillmentStatus::InTransit
    } else {
        scan_status
    };
    Ok(ParcelUpdatePlan::Updated {
        effective_status,
        parcel_upd_idx,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_insert_tracking_event_stmt(
    tid: &TrackingEventId,
    ctx: &RequestContext,
    ful: &FulfillmentDto,
    matched_pid: Option<&FulfillmentParcelId>,
    awb: &str,
    dedup_hash: &str,
    status: FulfillmentStatus,
    scan: &NormalizedWebhookScan,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO shipment_tracking_events (id, shop_id, fulfillment_id, parcel_id, awb_number, dedup_hash, status_code, status_label, provider_sub_status, location_city, hub_name, remarks, is_return, delivery_otp_verified, qc_passed, qc_image_url, qc_failure_reason, pod_photo_url, pod_signature_ref, receiver_name, receiver_relation, pod_lat_e7, pod_lng_e7, billed_weight_grams, event_time_ms, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            tid.into(),
            (&ctx.shop_id).into(),
            (&ful.id).into(),
            matched_pid.map(Into::into).unwrap_or(SqlValue::Null),
            awb.into(),
            dedup_hash.into(),
            status.as_str().into(),
            scan.status_label.as_str().into(),
            scan.provider_sub_status.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.location_city.as_str().into(),
            scan.hub_name.as_str().into(),
            scan.remarks.as_str().into(),
            SqlValue::Bool(scan.is_return),
            SqlValue::Bool(scan.delivery_otp_verified),
            scan.qc_passed.map(|b| SqlValue::Int(i64::from(b))).unwrap_or(SqlValue::Null),
            scan.qc_image_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.qc_failure_reason.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.pod_photo_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.pod_signature_ref.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.receiver_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.receiver_relation.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.pod_lat_e7.map(Into::into).unwrap_or(SqlValue::Null),
            scan.pod_lng_e7.map(Into::into).unwrap_or(SqlValue::Null),
            scan.billed_weight_grams.map(Into::into).unwrap_or(SqlValue::Null),
            scan.event_time_ms.into(),
            now_ms.into(),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_anomaly_stmt(
    ctx: &RequestContext,
    ful: &FulfillmentDto,
    tid: &TrackingEventId,
    kind: ScanAnomalyKind,
    severity: &str,
    billed: Option<i64>,
    chargeable: Option<i64>,
    details: serde_json::Value,
    now_ms: i64,
) -> SqlStmt {
    let aid = UlidId::new().as_str().to_string();
    SqlStmt::new(
        "INSERT INTO scan_anomalies (id, shop_id, fulfillment_id, tracking_event_id, anomaly_kind, severity, status, details_json, billed_weight_grams, chargeable_grams, version, created_at_ms, updated_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, 'OPEN', ?, ?, ?, 1, ?, ?)",
        vec![
            aid.into(),
            (&ctx.shop_id).into(),
            (&ful.id).into(),
            tid.as_str().into(),
            kind.as_str().into(),
            severity.into(),
            details.to_string().into(),
            billed.map(Into::into).unwrap_or(SqlValue::Null),
            chargeable.map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
            now_ms.into(),
        ],
    )
}

pub(crate) fn push_outbox(
    stmts: &mut Vec<SqlStmt>,
    extra: &mut Vec<DomainEventEnvelope>,
    ev: DomainEvent,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<(), EngineError> {
    let env = DomainEventEnvelope::new(ev, ctx.event_group_id.clone(), now_ms);
    stmts.push(env.to_outbox_record(OutboxEventId::new())?.into_insert_stmt());
    extra.push(env);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn commit_scan(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    lock_store: Option<&dyn LinearizableLock>,
    scoped_dedup: &ScopedKey,
    ctx: &RequestContext,
    stmts: Vec<SqlStmt>,
    upd_indices: Vec<(&'static str, usize)>,
    extra_envelopes: Vec<DomainEventEnvelope>,
    ful: &FulfillmentDto,
    awb: String,
    out_status: FulfillmentStatus,
    ndr_created: bool,
    now_ms: i64,
) -> Result<IngestCourierWebhookOutcome, EngineError> {
    let primary_ev = DomainEvent::ShipmentStatusUpdated {
        shop_id: ctx.shop_id.clone(),
        fulfillment_id: ful.id.clone(),
        awb_number: awb.clone(),
        status: out_status.as_str().to_string(),
    };
    let results = match commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::from_event(primary_ev)?,
        now_ms,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            if let Some(locks) = lock_store {
                let _ = locks.release_nx_once(scoped_dedup).await;
            }
            return Err(err);
        }
    };
    if let Err(err) = ensure_occ_updated(
        results.first().map_or(0, |r| r.rows_affected),
        "shipment_tracking_event",
        ful.id.as_str(),
    ) {
        if let Some(locks) = lock_store {
            let _ = locks.release_nx_once(scoped_dedup).await;
        }
        return Err(err);
    }
    for (entity, idx) in upd_indices {
        if let Err(err) = ensure_occ_updated(
            results.get(idx).map_or(0, |r| r.rows_affected),
            entity,
            ful.id.as_str(),
        ) {
            if let Some(locks) = lock_store {
                let _ = locks.release_nx_once(scoped_dedup).await;
            }
            return Err(err);
        }
    }
    if !ctx.resiliency.prevent_release_events {
        for env in extra_envelopes {
            sink.publish(env).await?;
        }
    }
    Ok(IngestCourierWebhookOutcome {
        deduped_noop: false,
        fulfillment_id: ful.id.clone(),
        awb_number: awb,
        normalized_status: out_status,
        ndr_created,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn quarantine_anomaly_and_commit(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    lock_store: Option<&dyn LinearizableLock>,
    scoped_dedup: &ScopedKey,
    ctx: &RequestContext,
    mut stmts: Vec<SqlStmt>,
    upd_indices: Vec<(&'static str, usize)>,
    mut extra_envelopes: Vec<DomainEventEnvelope>,
    ful: &FulfillmentDto,
    tid: &TrackingEventId,
    awb: String,
    kind: ScanAnomalyKind,
    severity: &str,
    details: serde_json::Value,
    now_ms: i64,
) -> Result<IngestCourierWebhookOutcome, EngineError> {
    stmts.push(build_anomaly_stmt(
        ctx, ful, tid, kind, severity, None, None, details, now_ms,
    ));
    push_outbox(
        &mut stmts,
        &mut extra_envelopes,
        DomainEvent::ScanAnomalyDetected {
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: ful.id.clone(),
            anomaly_kind: kind.as_str().to_string(),
            billed_weight_grams: None,
            chargeable_grams: None,
        },
        ctx,
        now_ms,
    )?;
    commit_scan(
        store,
        sink,
        lock_store,
        scoped_dedup,
        ctx,
        stmts,
        upd_indices,
        extra_envelopes,
        ful,
        awb,
        ful.status,
        false,
        now_ms,
    )
    .await
}
