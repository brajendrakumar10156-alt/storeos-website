//! Delivery task status transitions, stop reorder/skip, Open-Box OTP POD completion &
//! COD->UPI settlement sync (`storeos-tracking`).

use crate::errors::{occ_abort_delivery_task_stmt, TrackingModuleError};
use crate::geo_e7::CoordE7;
use crate::models_fleet::{
    CodSettlementMode, DeliveryStopDto, DeliveryTaskDto, DeliveryTaskStatus, StopStatus,
};
use crate::models_telemetry::CompleteTaskPodInput;
use crate::repository_tasks::TasksRepository;
use crate::route_optimizer::{optimize_route_stops, StopCandidate};
use crate::service_dispatch::{ensure_task_rider_owner, hash_pod_otp, DispatchService};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::security::hmac::constant_time_eq;
use storeos_kernel::types::{DeliveryTaskId, EngineError, FulfillmentId, Paise, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, normalize_optional_clean, require_non_empty,
    sanitize_safe_image_url, OutboxMutation,
};

const fn is_valid_task_transition(from: DeliveryTaskStatus, to: DeliveryTaskStatus) -> bool {
    if from.is_terminal() {
        return false;
    }
    matches!(
        (from, to),
        (
            DeliveryTaskStatus::PendingAssignment,
            DeliveryTaskStatus::Assigned | DeliveryTaskStatus::Canceled
        ) | (
            DeliveryTaskStatus::Assigned,
            DeliveryTaskStatus::EnRouteToPickup
                | DeliveryTaskStatus::PickedUp
                | DeliveryTaskStatus::FailedAttempt
                | DeliveryTaskStatus::Canceled
        ) | (
            DeliveryTaskStatus::EnRouteToPickup,
            DeliveryTaskStatus::PickedUp
                | DeliveryTaskStatus::FailedAttempt
                | DeliveryTaskStatus::Canceled
        ) | (
            DeliveryTaskStatus::PickedUp,
            DeliveryTaskStatus::InTransit
                | DeliveryTaskStatus::ArrivingSoon
                | DeliveryTaskStatus::Delivered
                | DeliveryTaskStatus::FailedAttempt
                | DeliveryTaskStatus::RtoInitiated
        ) | (
            DeliveryTaskStatus::InTransit,
            DeliveryTaskStatus::ArrivingSoon
                | DeliveryTaskStatus::Delivered
                | DeliveryTaskStatus::FailedAttempt
                | DeliveryTaskStatus::RtoInitiated
        ) | (
            DeliveryTaskStatus::ArrivingSoon,
            DeliveryTaskStatus::Delivered
                | DeliveryTaskStatus::FailedAttempt
                | DeliveryTaskStatus::RtoInitiated
        ) | (
            DeliveryTaskStatus::FailedAttempt,
            DeliveryTaskStatus::Assigned
                | DeliveryTaskStatus::InTransit
                | DeliveryTaskStatus::RtoInitiated
        )
    )
}

impl DispatchService {
    pub async fn transition_task_status(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        to_status: DeliveryTaskStatus,
        reason: Option<&str>,
        now_ms: i64,
    ) -> Result<DeliveryTaskDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            })?;
        ensure_task_rider_owner(ctx, &task)?;
        if !is_valid_task_transition(task.task_status, to_status) {
            return Err(EngineError::InvalidStateTransition {
                entity: "delivery_task",
                from: task.task_status.to_string(),
                to: to_status.to_string(),
            });
        }
        let scrub_sql = if to_status.is_terminal() {
            "UPDATE delivery_tasks SET task_status = ?, failure_reason = COALESCE(?, failure_reason), last_lat_e7 = NULL, last_lng_e7 = NULL, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ?"
        } else {
            "UPDATE delivery_tasks SET task_status = ?, failure_reason = COALESCE(?, failure_reason), version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ?"
        };
        let clean_reason = normalize_optional_clean(
            reason.map(ToString::to_string),
            "INVALID_STATUS_REASON",
            "Failure reason",
            200,
        )?;
        let stmts = vec![
            SqlStmt::new(
                scrub_sql,
                vec![
                    to_status.as_str().into(),
                    clean_reason.map_or(SqlValue::Null, SqlValue::Text),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    task_id.into(),
                    task.version.into(),
                ],
            ),
            occ_abort_delivery_task_stmt(),
        ];
        let mutation = OutboxMutation::named(
            "tracking.delivery_task_status_changed",
            serde_json::json!({ "shop_id": ctx.shop_id, "task_id": task_id, "status": to_status.as_str() }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            }
            .into())
    }

    pub async fn reorder_stops_for_task(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        current_coord: CoordE7,
        now_ms: i64,
    ) -> Result<Vec<DeliveryStopDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            })?;
        ensure_task_rider_owner(ctx, &task)?;
        let stops = TasksRepository::list_stops_for_task(store, &ctx.shop_id, task_id).await?;
        let cands: Vec<StopCandidate> = stops
            .iter()
            .map(|s| StopCandidate {
                id: s.id.clone(),
                coord: s.coord,
                locked: s.locked,
                original_seq: usize::try_from(s.sequence_no).unwrap_or(1),
            })
            .collect();
        let ordered = optimize_route_stops(current_coord, &cands)?;
        let mut stmts = Vec::with_capacity(ordered.len());
        for opt in &ordered {
            let seq_i64 = i64::try_from(opt.sequence_no).unwrap_or(1);
            stmts.push(SqlStmt::new(
                "UPDATE delivery_task_stops SET sequence_no = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND task_id = ? AND id = ?",
                vec![
                    seq_i64.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    task_id.into(),
                    opt.id.clone().into(),
                ],
            ));
        }
        store.exec_batch_atomic(stmts).await?;
        TasksRepository::list_stops_for_task(store, &ctx.shop_id, task_id).await
    }

    pub async fn skip_stop(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        stop_id: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<DeliveryStopDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            })?;
        ensure_task_rider_owner(ctx, &task)?;
        let stop = TasksRepository::find_stop_by_id(store, &ctx.shop_id, task_id, stop_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_stop",
                id: stop_id.to_string(),
            })?;
        if stop.stop_status == StopStatus::Completed {
            return Err(EngineError::Conflict {
                message: "Cannot skip an already completed stop".to_string(),
            });
        }
        let clean_reason = require_non_empty(reason, "MISSING_SKIP_REASON", "Skip reason", 200)?;
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE delivery_task_stops SET stop_status = 'SKIPPED', skipped_reason = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND task_id = ? AND id = ? AND version = ?",
                vec![
                    clean_reason.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    task_id.into(),
                    stop.id.clone().into(),
                    stop.version.into(),
                ],
            )])
            .await?;
        TasksRepository::find_stop_by_id(store, &ctx.shop_id, task_id, &stop.id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_stop",
                id: stop.id,
            }
            .into())
    }

    pub async fn complete_task_pod(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CompleteTaskPodInput,
        now_ms: i64,
    ) -> Result<DeliveryTaskDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, &input.task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: input.task_id.to_string(),
            })?;
        ensure_task_rider_owner(ctx, &task)?;
        if !matches!(
            task.task_status,
            DeliveryTaskStatus::PickedUp
                | DeliveryTaskStatus::InTransit
                | DeliveryTaskStatus::ArrivingSoon
        ) {
            return Err(EngineError::InvalidStateTransition {
                entity: "delivery_task",
                from: task.task_status.to_string(),
                to: "DELIVERED".to_string(),
            });
        }
        if let Some(c) = input.pod_coord {
            c.validate()?;
        }
        let pod_photo = match input.pod_photo_url.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            Some(raw) => Some(sanitize_safe_image_url(raw, "INVALID_POD_PHOTO_URL")?),
            None => None,
        };

        let mut otp_verified = !task.otp_required;
        if task.otp_required {
            let attempt = input
                .otp_attempt
                .as_deref()
                .ok_or_else(|| EngineError::Unauthorized("POD OTP attempt is required".into()))?;
            let stored_hex = TasksRepository::find_task_otp_digest(store, &ctx.shop_id, &task.id)
                .await?
                .ok_or_else(|| EngineError::Permanent("Missing stored OTP digest".to_string()))?;
            let cand_hex = hash_pod_otp(&ctx.shop_id, &task.id, attempt)
                .map_err(|_| EngineError::Unauthorized("Invalid POD OTP format".to_string()))?;
            if !constant_time_eq(cand_hex.as_bytes(), stored_hex.trim().as_bytes()) {
                return Err(EngineError::Unauthorized("Incorrect POD OTP code".to_string()));
            }
            otp_verified = true;
        }

        input.cod_collected_minor.validate_d1_safe()?;
        if task.collectable_cod_minor.0 > 0
            && input.cod_settlement_mode == CodSettlementMode::Cash
            && input.cod_collected_minor != task.collectable_cod_minor
        {
            return Err(EngineError::Validation {
                code: "COD_AMOUNT_MISMATCH",
                message: format!(
                    "Expected Cash COD {} paise, got {}",
                    task.collectable_cod_minor.0, input.cod_collected_minor.0
                ),
            });
        }

        let clean_sig = normalize_optional_clean(
            input.pod_signature_ref,
            "INVALID_POD_SIGNATURE_REF",
            "POD signature reference",
            120,
        )?;
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE delivery_tasks
                 SET task_status = 'DELIVERED', otp_verified = ?, pod_photo_url = ?, pod_signature_ref = ?,
                     pod_lat_e7 = ?, pod_lng_e7 = ?, cod_collected_minor = ?, cod_settlement_mode = ?,
                     last_lat_e7 = NULL, last_lng_e7 = NULL, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND task_status IN ('PICKED_UP', 'IN_TRANSIT', 'ARRIVING_SOON')",
                vec![
                    if otp_verified { 1_i64 } else { 0_i64 }.into(),
                    pod_photo.as_deref().map_or(SqlValue::Null, Into::into),
                    clean_sig.map_or(SqlValue::Null, SqlValue::Text),
                    input.pod_coord.map_or(SqlValue::Null, |c| SqlValue::Int(c.lat_e7)),
                    input.pod_coord.map_or(SqlValue::Null, |c| SqlValue::Int(c.lng_e7)),
                    input.cod_collected_minor.0.into(),
                    input.cod_settlement_mode.to_string().into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&task.id).into(),
                    task.version.into(),
                ],
            ),
            occ_abort_delivery_task_stmt(),
        ];

        if let Some(ref sid) = input.stop_id {
            stmts.push(SqlStmt::new(
                "UPDATE delivery_task_stops SET stop_status = 'COMPLETED', completed_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND task_id = ? AND id = ?",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&task.id).into(), sid.trim().into()],
            ));
        }
        if let Some(ref rid) = task.assigned_rider_id {
            let remaining =
                TasksRepository::count_active_tasks_for_rider(store, &ctx.shop_id, rid).await?;
            if remaining <= 1 {
                stmts.push(SqlStmt::new(
                    "UPDATE riders SET shift_status = 'ONLINE', updated_at_ms = ?, version = version + 1
                     WHERE shop_id = ? AND id = ? AND shift_status = 'IN_DELIVERY'",
                    vec![now_ms.into(), (&ctx.shop_id).into(), rid.into()],
                ));
            }
        }

        let ev = DomainEvent::DeliveryPodCaptured {
            shop_id: ctx.shop_id.clone(),
            delivery_task_id: task.id.clone(),
            fulfillment_id: task.fulfillment_id,
            order_id: task.order_id,
            otp_verified,
            has_photo: pod_photo.is_some(),
        };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
        TasksRepository::find_task_by_id(store, &ctx.shop_id, &task.id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task.id.to_string(),
            }
            .into())
    }

    /// Zeros active rider COD amount on an active task after a buyer converts COD -> UPI.
    pub async fn sync_cod_swapped_to_upi(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        fulfillment_id: &FulfillmentId,
        now_ms: i64,
    ) -> Result<bool, EngineError> {
        guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
        let Some(task) =
            TasksRepository::find_task_by_fulfillment(store, &ctx.shop_id, fulfillment_id).await?
        else {
            return Ok(false);
        };
        if task.collectable_cod_minor == Paise(0)
            && task.cod_settlement_mode == CodSettlementMode::UpiSwapped
        {
            return Ok(false);
        }
        let stmts = vec![
            SqlStmt::new(
                "UPDATE delivery_tasks
                 SET collectable_cod_minor = 0, cod_settlement_mode = 'UPI_SWAPPED',
                     version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?
                   AND (collectable_cod_minor != 0 OR cod_settlement_mode != 'UPI_SWAPPED')",
                vec![
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&task.id).into(),
                    task.version.into(),
                ],
            ),
            occ_abort_delivery_task_stmt(),
        ];
        let mutation = OutboxMutation::named(
            "tracking.cod_swapped_to_upi",
            serde_json::json!({
                "shop_id": ctx.shop_id,
                "task_id": task.id,
                "fulfillment_id": fulfillment_id,
                "previous_cod_minor": task.collectable_cod_minor.0,
            }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        Ok(true)
    }
}
