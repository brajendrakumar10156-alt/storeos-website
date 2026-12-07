//! Single-scan atomic ingestion logic (`webhooks.rs` helper): cross-carrier guard,
//! `LinearizableKey::TrackingWebhookDedup`, parcel_id & SSRF checks, parcel rollup,
//! weight discrepancy & regressive/post-terminal anomaly quarantine, `MAX_NDR_ATTEMPTS` auto-RTO
//! & atomic OCC abort guard.

use crate::engine_fsm::{assert_can_transition_fulfillment, normalize_tracking_status};
use crate::errors::occ_abort_fulfillment_stmt;
use crate::models::{FulfillmentDto, FulfillmentStatus};
use crate::models_tracking_v2::{NormalizedWebhookScan, ScanAnomalyKind};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::validators::validate_awb;
use crate::webhooks::IngestCourierWebhookOutcome;
use crate::webhooks_ingest_stmts::{
    append_parcel_update_stmts, build_anomaly_stmt, build_insert_tracking_event_stmt, commit_scan,
    push_outbox, quarantine_anomaly_and_commit, resolve_multi_parcel_pid,
    validate_scan_media_and_coords, ParcelUpdatePlan,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    EngineError, FulfillmentParcelId, LinearizableKey, NdrEventId, RequestContext, ScopedKey,
    TrackingEventId,
};

const WEIGHT_DISCREPANCY_TOLERANCE_GRAMS: i64 = 50;
const WEBHOOK_DEDUP_LOCK_TTL_SECS: u64 = 300;

pub(crate) async fn process_normalized_scan(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    lock_store: Option<&dyn LinearizableLock>,
    ctx: &RequestContext,
    clean_prov: &str,
    scan: NormalizedWebhookScan,
    now_ms: i64,
) -> Result<IngestCourierWebhookOutcome, EngineError> {
    let awb = validate_awb(&scan.awb_or_parcel)?;
    validate_scan_media_and_coords(&scan)?;
    let (ful, matched_pid) =
        FulfillmentOpsRepository::find_fulfillment_by_awb_or_parcel(store, &ctx.shop_id, &awb)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment_awb".into(),
                id: awb.clone(),
            })?;

    if ful.provider_id != clean_prov {
        return Err(EngineError::Forbidden {
            resource: "shipment".into(),
            operation: "carrier_provider_mismatch".into(),
        });
    }

    let status = normalize_tracking_status(&scan.status_code)?;
    let dedup_input = format!(
        "{clean_prov}|{awb}|{}|{}|{}",
        status.as_str(),
        scan.event_time_ms,
        scan.hub_name.trim()
    );
    let dedup_hash = sha256_hex(dedup_input.as_bytes());
    let dedup_key = LinearizableKey::TrackingWebhookDedup {
        shop_id: ctx.shop_id.clone(),
        provider: clean_prov.to_string(),
        dedup_key: dedup_hash.clone(),
    };
    let scoped_dedup = dedup_key.to_scoped_key()?;

    let existing = store
        .query_one_opt(
            "SELECT id FROM shipment_tracking_events WHERE shop_id = ? AND dedup_hash = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), dedup_hash.as_str().into()],
        )
        .await?;
    if existing.is_some() {
        return Ok(IngestCourierWebhookOutcome {
            deduped_noop: true,
            fulfillment_id: ful.id,
            awb_number: awb,
            normalized_status: status,
            ndr_created: false,
        });
    }

    if let Some(locks) = lock_store
        && !locks.set_nx_once(&scoped_dedup, WEBHOOK_DEDUP_LOCK_TTL_SECS).await?
    {
        return Ok(IngestCourierWebhookOutcome {
            deduped_noop: true,
            fulfillment_id: ful.id,
            awb_number: awb,
            normalized_status: status,
            ndr_created: false,
        });
    }

    let res = process_locked_scan(
        store,
        sink,
        lock_store,
        &scoped_dedup,
        ctx,
        &ful,
        matched_pid,
        awb,
        status,
        &dedup_hash,
        &scan,
        now_ms,
    )
    .await;
    if res.is_err()
        && let Some(locks) = lock_store
    {
        let _ = locks.release_nx_once(&scoped_dedup).await;
    }
    res
}

#[allow(clippy::too_many_arguments)]
async fn process_locked_scan(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    lock_store: Option<&dyn LinearizableLock>,
    scoped_dedup: &ScopedKey,
    ctx: &RequestContext,
    ful: &FulfillmentDto,
    matched_pid: Option<FulfillmentParcelId>,
    awb: String,
    status: FulfillmentStatus,
    dedup_hash: &str,
    scan: &NormalizedWebhookScan,
    now_ms: i64,
) -> Result<IngestCourierWebhookOutcome, EngineError> {
    let resolved_pid =
        resolve_multi_parcel_pid(store, &ctx.shop_id, &ful.id, matched_pid, &awb).await?;
    let tid = TrackingEventId::new();
    let mut stmts = vec![build_insert_tracking_event_stmt(
        &tid,
        ctx,
        ful,
        resolved_pid.as_ref(),
        &awb,
        dedup_hash,
        status,
        scan,
        now_ms,
    )];
    let mut extra_envelopes = Vec::new();
    let mut upd_indices: Vec<(&'static str, usize)> = Vec::new();
    let mut cur_version = ful.version;

    if let Some(billed) = scan.billed_weight_grams
        && ful.chargeable_grams > 0
        && billed.saturating_sub(ful.chargeable_grams) > WEIGHT_DISCREPANCY_TOLERANCE_GRAMS
    {
        let diff = billed.saturating_sub(ful.chargeable_grams);
        upd_indices.push(("fulfillment", stmts.len()));
        stmts.push(SqlStmt::new(
            "UPDATE fulfillments SET billed_weight_grams = ?, weight_discrepancy_grams = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                billed.into(),
                diff.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&ful.id).into(),
                cur_version.into(),
            ],
        ));
        stmts.push(occ_abort_fulfillment_stmt());
        cur_version = cur_version.saturating_add(1);
        stmts.push(build_anomaly_stmt(
            ctx,
            ful,
            &tid,
            ScanAnomalyKind::WeightDiscrepancy,
            "WARNING",
            Some(billed),
            Some(ful.chargeable_grams),
            json!({"billed_weight_grams": billed, "chargeable_grams": ful.chargeable_grams, "diff_grams": diff}),
            now_ms,
        ));
        push_outbox(
            &mut stmts,
            &mut extra_envelopes,
            DomainEvent::ScanAnomalyDetected {
                shop_id: ctx.shop_id.clone(),
                fulfillment_id: ful.id.clone(),
                anomaly_kind: ScanAnomalyKind::WeightDiscrepancy.as_str().to_string(),
                billed_weight_grams: Some(billed),
                chargeable_grams: Some(ful.chargeable_grams),
            },
            ctx,
            now_ms,
        )?;
    }

    let mut ndr_created = false;
    let is_terminal = matches!(
        ful.status,
        FulfillmentStatus::Delivered | FulfillmentStatus::RtoDelivered | FulfillmentStatus::Canceled
    );

    if scan.qc_passed == Some(false) && (ful.is_return || scan.is_return) {
        upd_indices.push(("fulfillment", stmts.len()));
        stmts.push(SqlStmt::new(
            "UPDATE fulfillments SET rvp_dispute_status = 'OPEN', version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![now_ms.into(), (&ctx.shop_id).into(), (&ful.id).into(), cur_version.into()],
        ));
        stmts.push(occ_abort_fulfillment_stmt());
        stmts.push(build_anomaly_stmt(
            ctx,
            ful,
            &tid,
            ScanAnomalyKind::RvpQcFailed,
            "CRITICAL",
            None,
            None,
            json!({"reason": scan.qc_failure_reason}),
            now_ms,
        ));
        push_outbox(
            &mut stmts,
            &mut extra_envelopes,
            DomainEvent::RvpQcRecorded {
                shop_id: ctx.shop_id.clone(),
                fulfillment_id: ful.id.clone(),
                qc_passed: false,
                qc_failure_reason: scan.qc_failure_reason.clone(),
            },
            ctx,
            now_ms,
        )?;
        let out_status = ful.status;
        return commit_scan(
            store, sink, lock_store, scoped_dedup, ctx, stmts, upd_indices, extra_envelopes,
            ful, awb, out_status, false, now_ms,
        )
        .await;
    }

    if is_terminal {
        return quarantine_anomaly_and_commit(
            store, sink, lock_store, scoped_dedup, ctx, stmts, upd_indices, extra_envelopes,
            ful, &tid, awb, ScanAnomalyKind::PostDeliveryScan, "CRITICAL",
            json!({"current_status": ful.status.as_str(), "scan_status": status.as_str()}),
            now_ms,
        )
        .await;
    }

    let fsm_ok = assert_can_transition_fulfillment(
        ful.status,
        status,
        ful.workflow_mode,
        ful.is_return,
        true,
        ful.eway_status.as_deref(),
    )
    .is_ok();

    if !fsm_ok {
        return quarantine_anomaly_and_commit(
            store, sink, lock_store, scoped_dedup, ctx, stmts, upd_indices, extra_envelopes,
            ful, &tid, awb, ScanAnomalyKind::RegressiveScan, "WARNING",
            json!({"from": ful.status.as_str(), "to": status.as_str()}),
            now_ms,
        )
        .await;
    }

    let mut effective_status = status;
    if let Some(ref pid) = resolved_pid {
        match append_parcel_update_stmts(store, ctx, ful, pid, status, scan, &mut stmts).await? {
            ParcelUpdatePlan::Updated {
                effective_status: eff,
                parcel_upd_idx,
            } => {
                effective_status = eff;
                upd_indices.push(("fulfillment_parcel", parcel_upd_idx));
            }
            ParcelUpdatePlan::TerminalParcelConflict {
                parcel_status,
                scan_parcel_status,
            } => {
                return quarantine_anomaly_and_commit(
                    store, sink, lock_store, scoped_dedup, ctx, stmts, upd_indices, extra_envelopes,
                    ful, &tid, awb, ScanAnomalyKind::PostDeliveryScan, "CRITICAL",
                    json!({
                        "parcel_id": pid.as_str(),
                        "current_parcel_status": parcel_status.as_str(),
                        "scan_parcel_status": scan_parcel_status.as_str()
                    }),
                    now_ms,
                )
                .await;
            }
        }
    }

    if matches!(
        status,
        FulfillmentStatus::NdrPending | FulfillmentStatus::DeliveryAttemptFailed
    ) {
        let meta = FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(
            store, &ctx.shop_id, &ful.id,
        )
        .await?;
        let max_att = meta.map_or(3, |m| m.max_ndr_attempts).max(1);
        let attempt_no =
            FulfillmentTrackingV2Repository::max_ndr_attempt_no(store, &ctx.shop_id, &ful.id)
                .await?
                + 1;
        let nid = NdrEventId::new();
        let reason_code = scan.ndr_reason_code.as_deref().unwrap_or("COURIER_NDR");
        stmts.push(SqlStmt::new(
            "INSERT INTO ndr_events (id, shop_id, fulfillment_id, awb_number, attempt_no, reason_code, reason_text, ndr_status, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'OPEN', ?, ?)",
            vec![
                (&nid).into(),
                (&ctx.shop_id).into(),
                (&ful.id).into(),
                awb.clone().into(),
                attempt_no.into(),
                reason_code.into(),
                scan.remarks.clone().into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        push_outbox(
            &mut stmts,
            &mut extra_envelopes,
            DomainEvent::NdrRaised {
                shop_id: ctx.shop_id.clone(),
                fulfillment_id: ful.id.clone(),
                ndr_id: nid,
                attempt_no,
            },
            ctx,
            now_ms,
        )?;
        ndr_created = true;
        if attempt_no >= max_att {
            effective_status = FulfillmentStatus::RtoInitiated;
            push_outbox(
                &mut stmts,
                &mut extra_envelopes,
                DomainEvent::RtoEscalated {
                    shop_id: ctx.shop_id.clone(),
                    fulfillment_id: ful.id.clone(),
                    order_id: ful.order_id.clone(),
                    attempt_no,
                    reason_code: "MAX_NDR_EXCEEDED".to_string(),
                },
                ctx,
                now_ms,
            )?;
        }
    }

    let rto_reason = if effective_status == FulfillmentStatus::RtoInitiated && ndr_created {
        Some("MAX_NDR_EXCEEDED")
    } else {
        None
    };
    let shipped_at = if matches!(effective_status, FulfillmentStatus::PickedUp | FulfillmentStatus::InTransit) {
        ful.shipped_at_ms.or(Some(scan.event_time_ms))
    } else {
        ful.shipped_at_ms
    };
    let delivered_at = if !scan.is_return && matches!(effective_status, FulfillmentStatus::Delivered) {
        ful.delivered_at_ms.or(Some(scan.event_time_ms))
    } else {
        ful.delivered_at_ms
    };
    let rto_init = if matches!(effective_status, FulfillmentStatus::RtoInitiated) {
        ful.rto_initiated_at_ms.or(Some(scan.event_time_ms))
    } else {
        ful.rto_initiated_at_ms
    };
    let rto_dlvd = if matches!(effective_status, FulfillmentStatus::RtoDelivered) {
        ful.rto_delivered_at_ms.or(Some(scan.event_time_ms))
    } else {
        ful.rto_delivered_at_ms
    };

    upd_indices.push(("fulfillment", stmts.len()));
    stmts.push(SqlStmt::new(
        "UPDATE fulfillments SET fulfillment_status = ?, tracking_status = ?, shipped_at_ms = ?, delivered_at_ms = ?, rto_initiated_at_ms = ?, rto_delivered_at_ms = ?, rto_reason_code = COALESCE(?, rto_reason_code), delivery_otp_verified = ?, pod_signature_ref = COALESCE(?, pod_signature_ref), pod_photo_url = COALESCE(?, pod_photo_url), promised_edd_ms = COALESCE(promised_edd_ms, ?), version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ?",
        vec![
            effective_status.as_str().into(),
            effective_status.as_str().into(),
            shipped_at.map(Into::into).unwrap_or(SqlValue::Null),
            delivered_at.map(Into::into).unwrap_or(SqlValue::Null),
            rto_init.map(Into::into).unwrap_or(SqlValue::Null),
            rto_dlvd.map(Into::into).unwrap_or(SqlValue::Null),
            rto_reason.map(Into::into).unwrap_or(SqlValue::Null),
            SqlValue::Bool(scan.delivery_otp_verified || ful.delivery_otp_verified),
            scan.pod_signature_ref.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.pod_photo_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            scan.promised_edd_ms.map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&ful.id).into(),
            cur_version.into(),
        ],
    ));
    stmts.push(occ_abort_fulfillment_stmt());

    if matches!(effective_status, FulfillmentStatus::Delivered) && !scan.is_return && !ful.is_return {
        push_outbox(
            &mut stmts,
            &mut extra_envelopes,
            DomainEvent::ShipmentDelivered {
                shop_id: ctx.shop_id.clone(),
                fulfillment_id: ful.id.clone(),
                order_id: ful.order_id.clone(),
                collectable_cod_minor: ful.collectable_cod_minor,
            },
            ctx,
            now_ms,
        )?;
    }

    commit_scan(
        store, sink, lock_store, scoped_dedup, ctx, stmts, upd_indices, extra_envelopes, ful,
        awb, effective_status, ndr_created, now_ms,
    )
    .await
}
