//! Delivery task creation & canonical dual-lock rider dispatch (`DeliveryTaskDispatch -> RiderActiveClaim`)
//! (`storeos-tracking`).

use crate::errors::{occ_abort_delivery_task_stmt, TrackingModuleError};
use crate::models_fleet::{DeliveryTaskDto, DeliveryTaskStatus, RiderStatus, StopKind};
use crate::models_telemetry::{AssignTaskInput, CreateDeliveryTaskInput};
use crate::repository_fleet::FleetRepository;
use crate::repository_tasks::TasksRepository;
use crate::service_fleet::mask_phone_idempotent;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    Actor, DeliveryTaskId, EngineError, LinearizableKey, RequestContext, RiderId, ShopId, UlidId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, normalize_optional_clean, require_non_empty,
    OutboxMutation,
};

pub struct DispatchService;

pub(crate) fn hash_pod_otp(
    shop_id: &ShopId,
    task_id: &DeliveryTaskId,
    otp_raw: &str,
) -> Result<String, EngineError> {
    let clean = otp_raw.trim();
    if !(4..=6).contains(&clean.len()) || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_POD_OTP_FORMAT",
            message: "POD OTP must be 4..=6 ASCII digits".to_string(),
        });
    }
    let msg = format!("storeos_pod_otp:{shop_id}:{task_id}:{clean}");
    Ok(sha256_hex(msg.as_bytes()))
}

pub(crate) fn ensure_task_rider_owner(
    ctx: &RequestContext,
    task: &DeliveryTaskDto,
) -> Result<(), EngineError> {
    if let Actor::Rider { rider_id, .. } = &ctx.actor
        && task.assigned_rider_id.as_ref() != Some(rider_id)
    {
        return Err(EngineError::Forbidden {
            resource: "delivery_task".to_string(),
            operation: "update".to_string(),
        });
    }
    Ok(())
}

impl DispatchService {
    pub async fn get_task(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
    ) -> Result<Option<DeliveryTaskDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "delivery_task", "read")?;
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id).await?;
        if let Some(ref t) = task {
            ensure_task_rider_owner(ctx, t)?;
        }
        Ok(task)
    }

    pub async fn create_delivery_task(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateDeliveryTaskInput,
        now_ms: i64,
    ) -> Result<DeliveryTaskDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "delivery_task", "create")?;
        input.pickup_coord.validate()?;
        input.drop_coord.validate()?;
        input.collectable_cod_minor.validate_d1_safe()?;
        if input.weight_grams < 0 {
            return Err(EngineError::Validation {
                code: "INVALID_WEIGHT",
                message: "weight_grams cannot be negative".to_string(),
            });
        }
        let task_id = DeliveryTaskId::new();
        let clean_group_id = normalize_optional_clean(
            input.order_group_id.clone(),
            "INVALID_ORDER_GROUP_ID",
            "Order group ID",
            64,
        )?;
        let clean_pin = normalize_optional_clean(
            input.drop_pin.clone(),
            "INVALID_PINCODE",
            "Drop pincode",
            16,
        )?;
        let otp_digest = match input.otp_raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(hash_pod_otp(&ctx.shop_id, &task_id, raw)?),
            None => None,
        };
        let otp_req = if otp_digest.is_some() { 1_i64 } else { 0_i64 };
        let cod_mode = if input.collectable_cod_minor.0 > 0 { "CASH" } else { "PREPAID" };

        let mut stmts = Vec::with_capacity(input.stops.len().max(2) + 2);
        stmts.push(SqlStmt::new(
            "INSERT INTO delivery_tasks (id, shop_id, seller_id, fulfillment_id, order_id, order_group_id, stock_location_id, task_kind, task_status, pickup_lat_e7, pickup_lng_e7, drop_lat_e7, drop_lng_e7, drop_pin, promised_arrival_ms, weight_grams, collectable_cod_minor, cod_collected_minor, cod_settlement_mode, otp_required, otp_digest_hex, otp_verified, version, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'PENDING_ASSIGNMENT', ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, 0, 1, ?, ?)",
            vec![
                (&task_id).into(),
                (&ctx.shop_id).into(),
                input.seller_id.as_ref().map_or(SqlValue::Null, Into::into),
                (&input.fulfillment_id).into(),
                input.order_id.as_ref().map_or(SqlValue::Null, Into::into),
                clean_group_id.map_or(SqlValue::Null, SqlValue::Text),
                input.stock_location_id.as_ref().map_or(SqlValue::Null, Into::into),
                input.task_kind.to_string().into(),
                input.pickup_coord.lat_e7.into(),
                input.pickup_coord.lng_e7.into(),
                input.drop_coord.lat_e7.into(),
                input.drop_coord.lng_e7.into(),
                clean_pin.map_or(SqlValue::Null, SqlValue::Text),
                input.promised_arrival_ms.map_or(SqlValue::Null, SqlValue::Int),
                input.weight_grams.into(),
                input.collectable_cod_minor.0.into(),
                cod_mode.into(),
                otp_req.into(),
                otp_digest.map_or(SqlValue::Null, SqlValue::Text),
                now_ms.into(),
                now_ms.into(),
            ],
        ));

        Self::push_initial_stop_stmts(&mut stmts, &ctx.shop_id, &task_id, &input, now_ms)?;
        let mutation = OutboxMutation::named(
            "tracking.delivery_task_created",
            serde_json::json!({ "shop_id": ctx.shop_id, "task_id": task_id, "fulfillment_id": input.fulfillment_id }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        TasksRepository::find_task_by_id(store, &ctx.shop_id, &task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            }
            .into())
    }

    fn push_initial_stop_stmts(
        stmts: &mut Vec<SqlStmt>,
        shop_id: &ShopId,
        task_id: &DeliveryTaskId,
        input: &CreateDeliveryTaskInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        if input.stops.is_empty() {
            for (idx, (kind, coord, locked, label)) in [
                (StopKind::Pickup, input.pickup_coord, true, "Origin Pickup"),
                (StopKind::Drop, input.drop_coord, false, "Buyer Drop"),
            ]
            .into_iter()
            .enumerate()
            {
                stmts.push(SqlStmt::new(
                    "INSERT INTO delivery_task_stops (id, shop_id, task_id, sequence_no, stop_kind, stop_status, lat_e7, lng_e7, radius_m, address_summary, locked, version, created_at_ms, updated_at_ms)
                     VALUES (?, ?, ?, ?, ?, 'PENDING', ?, ?, 100, ?, ?, 1, ?, ?)",
                    vec![
                        UlidId::new().to_string().into(),
                        shop_id.into(),
                        task_id.into(),
                        i64::try_from(idx + 1).unwrap_or(1).into(),
                        kind.to_string().into(),
                        coord.lat_e7.into(),
                        coord.lng_e7.into(),
                        label.into(),
                        if locked { 1_i64 } else { 0_i64 }.into(),
                        now_ms.into(),
                        now_ms.into(),
                    ],
                ));
            }
            return Ok(());
        }
        for (idx, stop) in input.stops.iter().enumerate() {
            stop.coord.validate()?;
            if stop.radius_m <= 0 {
                return Err(EngineError::Validation {
                    code: "INVALID_STOP_RADIUS",
                    message: "Stop radius_m must be > 0".to_string(),
                });
            }
            let clean_addr = require_non_empty(&stop.address_summary, "INVALID_STOP_ADDR", "Stop address", 250)?;
            let masked_phone = match stop.customer_masked_phone.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => SqlValue::Text(mask_phone_idempotent(raw)?),
                None => SqlValue::Null,
            };
            stmts.push(SqlStmt::new(
                "INSERT INTO delivery_task_stops (id, shop_id, task_id, sequence_no, stop_kind, stop_status, lat_e7, lng_e7, radius_m, address_summary, customer_masked_phone, locked, version, created_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, 'PENDING', ?, ?, ?, ?, ?, ?, 1, ?, ?)",
                vec![
                    UlidId::new().to_string().into(),
                    shop_id.into(),
                    task_id.into(),
                    i64::try_from(idx + 1).unwrap_or(1).into(),
                    stop.stop_kind.to_string().into(),
                    stop.coord.lat_e7.into(),
                    stop.coord.lng_e7.into(),
                    stop.radius_m.into(),
                    clean_addr.into(),
                    masked_phone,
                    if stop.locked { 1_i64 } else { 0_i64 }.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }
        Ok(())
    }

    /// Acquires locks in fixed canonical order (`DeliveryTaskDispatch` -> `RiderActiveClaim`)
    /// and always releases both locks on error or completion.
    pub async fn assign_task(
        store: &dyn SqlStore,
        lock: &dyn LinearizableLock,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AssignTaskInput,
        now_ms: i64,
    ) -> Result<DeliveryTaskDto, EngineError> {
        let task_id = &input.task_id;
        let rider_id: &RiderId = &input.rider_id;
        let vehicle_id = input.vehicle_id.as_deref();
        guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
        if let Actor::Rider { rider_id: self_id, .. } = &ctx.actor
            && self_id != rider_id
        {
            return Err(EngineError::Forbidden {
                resource: "delivery_task".to_string(),
                operation: "assign_other_rider".to_string(),
            });
        }
        let task_key = LinearizableKey::DeliveryTaskDispatch {
            shop_id: ctx.shop_id.clone(),
            task_id: task_id.clone(),
        }
        .to_scoped_key()?;
        let rider_key = LinearizableKey::RiderActiveClaim {
            shop_id: ctx.shop_id.clone(),
            rider_id: rider_id.clone(),
        }
        .to_scoped_key()?;

        let task_owner = lock.acquire_lock(&task_key, 15).await?.ok_or_else(|| {
            EngineError::Conflict {
                message: format!("Delivery task '{task_id}' dispatch lock busy"),
            }
        })?;
        let rider_owner = match lock.acquire_lock(&rider_key, 15).await {
            Ok(Some(owner)) => owner,
            Ok(None) => {
                let _ = lock.release_lock(&task_key, &task_owner).await;
                return Err(EngineError::Conflict {
                    message: format!("Rider '{rider_id}' dispatch lock busy"),
                });
            }
            Err(err) => {
                let _ = lock.release_lock(&task_key, &task_owner).await;
                return Err(err);
            }
        };

        let result =
            Self::assign_task_inner(store, sink, ctx, task_id, rider_id, vehicle_id, now_ms).await;
        let _ = lock.release_lock(&rider_key, &rider_owner).await;
        let _ = lock.release_lock(&task_key, &task_owner).await;
        result
    }

    async fn assign_task_inner(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        rider_id: &RiderId,
        vehicle_id: Option<&str>,
        now_ms: i64,
    ) -> Result<DeliveryTaskDto, EngineError> {
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            })?;
        if !matches!(
            task.task_status,
            DeliveryTaskStatus::PendingAssignment | DeliveryTaskStatus::FailedAttempt
        ) {
            return Err(EngineError::InvalidStateTransition {
                entity: "delivery_task",
                from: task.task_status.to_string(),
                to: "ASSIGNED".to_string(),
            });
        }
        let rider = FleetRepository::find_rider_by_id(store, &ctx.shop_id, rider_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "rider",
                id: rider_id.to_string(),
            })?;
        if rider.status != RiderStatus::Active {
            return Err(EngineError::Conflict {
                message: format!("Rider '{rider_id}' is not ACTIVE"),
            });
        }
        if rider.license_expiry_ms.is_some_and(|exp| exp <= now_ms) {
            return Err(EngineError::Validation {
                code: "EXPIRED_DRIVER_LICENSE",
                message: "Rider driver license is expired".to_string(),
            });
        }
        let shift = FleetRepository::find_active_shift_for_rider(store, &ctx.shop_id, rider_id)
            .await?
            .ok_or_else(|| EngineError::Conflict {
                message: format!("Rider '{rider_id}' has no active ONLINE shift"),
            })?;
        let eff_vid = vehicle_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or(shift.vehicle_id)
            .or(rider.vehicle_id)
            .ok_or_else(|| EngineError::Validation {
                code: "VEHICLE_REQUIRED",
                message: "Vehicle ID is required for capacity-checked dispatch".to_string(),
            })?;
        let vehicle = FleetRepository::find_vehicle_by_id(store, &ctx.shop_id, &eff_vid)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "vehicle",
                id: eff_vid.clone(),
            })?;
        if !vehicle.is_active {
            return Err(EngineError::Conflict {
                message: format!("Vehicle '{eff_vid}' is inactive"),
            });
        }
        let current_load =
            TasksRepository::sum_active_payload_grams_for_rider(store, &ctx.shop_id, rider_id)
                .await?;
        let projected_load = current_load.saturating_add(task.weight_grams);
        if projected_load > vehicle.max_payload_grams {
            return Err(EngineError::Validation {
                code: "VEHICLE_CAPACITY_EXCEEDED",
                message: format!(
                    "Projected payload {projected_load}g exceeds vehicle limit {}g",
                    vehicle.max_payload_grams
                ),
            });
        }

        let stmts = vec![
            SqlStmt::new(
                "UPDATE delivery_tasks
                 SET task_status = 'ASSIGNED', assigned_rider_id = ?, assigned_vehicle_id = ?, shift_id = ?,
                     version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND task_status IN ('PENDING_ASSIGNMENT', 'FAILED_ATTEMPT') AND deleted_at_ms IS NULL",
                vec![
                    rider_id.into(),
                    vehicle.id.clone().into(),
                    shift.id.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    task_id.into(),
                    task.version.into(),
                ],
            ),
            occ_abort_delivery_task_stmt(),
            SqlStmt::new(
                "UPDATE delivery_task_stops SET rider_id = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND task_id = ?",
                vec![rider_id.into(), now_ms.into(), (&ctx.shop_id).into(), task_id.into()],
            ),
            SqlStmt::new(
                "UPDATE riders SET shift_status = 'IN_DELIVERY', version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), rider_id.into(), rider.version.into()],
            ),
        ];
        let ev = DomainEvent::DeliveryTaskAssigned {
            shop_id: ctx.shop_id.clone(),
            delivery_task_id: task_id.clone(),
            fulfillment_id: task.fulfillment_id,
            order_id: task.order_id,
            rider_id: rider_id.clone(),
        };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;
        TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            }
            .into())
    }
}
