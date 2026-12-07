//! Fleet driver onboarding, phone sealing/masking, monotonic vehicle odometer & shift
//! lifecycle service (`storeos-tracking`). Zero raw phone PII leaked in DTOs.

use crate::decoders::{decode_shift_row, decode_vehicle_row, SHIFT_COLS, VEHICLE_COLS};
use crate::errors::{ensure_occ_updated, TrackingModuleError};
use crate::models_fleet::{RiderDto, RiderShiftDto, RiderStatus, VehicleDto};
use crate::models_telemetry::{CreateRiderInput, CreateVehicleInput, StartShiftInput};
use crate::repository_fleet::FleetRepository;
use crate::repository_tasks::TasksRepository;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::security::sanitize::mask_india_phone_display;
use storeos_kernel::types::{Actor, EngineError, RequestContext, RiderId, SecretString};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, normalize_optional_clean, require_non_empty,
    OutboxMutation,
};

pub struct FleetService;

pub(crate) fn mask_phone_idempotent(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.len() == 14
        && trimmed.starts_with("+91-XXXXXX")
        && trimmed.bytes().skip(10).all(|b| b.is_ascii_digit())
    {
        return Ok(trimmed.to_string());
    }
    let digit_count = trimmed.bytes().filter(u8::is_ascii_digit).count();
    if digit_count < 10 {
        return Err(EngineError::Validation {
            code: "INVALID_PHONE_NUMBER",
            message: "Phone number must contain at least 10 digits".to_string(),
        });
    }
    let masked = mask_india_phone_display(trimmed);
    if masked == "****" {
        return Err(EngineError::Validation {
            code: "INVALID_PHONE_NUMBER",
            message: "Unable to normalize phone number".to_string(),
        });
    }
    Ok(masked)
}

fn ensure_self_rider_or_staff(
    ctx: &RequestContext,
    target_rider_id: &RiderId,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    if let Actor::Rider { rider_id, .. } = &ctx.actor
        && rider_id != target_rider_id
    {
        return Err(EngineError::Forbidden {
            resource: resource.to_string(),
            operation: operation.to_string(),
        });
    }
    Ok(())
}

impl FleetService {
    pub async fn create_rider(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sealing_master_key: Option<&SecretString>,
        input: CreateRiderInput,
        now_ms: i64,
    ) -> Result<RiderDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "rider", "create")?;
        let display_name =
            require_non_empty(&input.display_name, "INVALID_RIDER_NAME", "Rider name", 120)?;
        let phone_masked = mask_phone_idempotent(&input.phone_raw)?;
        let license_no = normalize_optional_clean(
            input.license_no,
            "INVALID_LICENSE_NO",
            "Driver license number",
            64,
        )?;

        if let Some(exp) = input.license_expiry_ms
            && exp <= now_ms
        {
            return Err(EngineError::Validation {
                code: "EXPIRED_DRIVER_LICENSE",
                message: "Driver license expiry timestamp is already in the past".to_string(),
            });
        }

        let rider_id = RiderId::new();
        let sealed_phone = match sealing_master_key {
            Some(master) => {
                let aad = format!("{}:rider_phone:{}", ctx.shop_id, rider_id);
                let cipher = seal_secret_v2(
                    master,
                    &aad,
                    &SecretString::new(input.phone_raw.trim().to_string()),
                )?;
                SqlValue::Text(cipher)
            }
            None => SqlValue::Null,
        };

        let stmt = SqlStmt::new(
            "INSERT INTO riders (id, shop_id, user_id, seller_id, display_name, phone_masked, phone_sealed, status, shift_status, license_no, license_expiry_ms, rating_x100, version, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'ACTIVE', 'OFFLINE', ?, ?, 500, 1, ?, ?)",
            vec![
                (&rider_id).into(),
                (&ctx.shop_id).into(),
                (&input.user_id).into(),
                input.seller_id.as_ref().map_or(SqlValue::Null, Into::into),
                display_name.into(),
                phone_masked.into(),
                sealed_phone,
                license_no.map_or(SqlValue::Null, SqlValue::Text),
                input.license_expiry_ms.map_or(SqlValue::Null, SqlValue::Int),
                now_ms.into(),
                now_ms.into(),
            ],
        );

        let mutation = OutboxMutation::named(
            "tracking.rider_created",
            serde_json::json!({ "shop_id": ctx.shop_id, "rider_id": rider_id }),
        );
        commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
        FleetRepository::find_rider_by_id(store, &ctx.shop_id, &rider_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "rider",
                id: rider_id.to_string(),
            }
            .into())
    }

    pub async fn get_rider(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        rider_id: &RiderId,
    ) -> Result<Option<RiderDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rider", "read")?;
        ensure_self_rider_or_staff(ctx, rider_id, "rider", "read")?;
        FleetRepository::find_rider_by_id(store, &ctx.shop_id, rider_id).await
    }

    pub async fn create_vehicle(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CreateVehicleInput,
        now_ms: i64,
    ) -> Result<VehicleDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "rider", "create")?;
        let reg = require_non_empty(
            &input.registration_no,
            "INVALID_VEHICLE_REG",
            "Registration number",
            24,
        )?
        .to_ascii_uppercase();
        if input.max_payload_grams <= 0 || input.max_volume_cm3 <= 0 || input.current_odometer_meters < 0 {
            return Err(EngineError::Validation {
                code: "INVALID_VEHICLE_SPECS",
                message: "Vehicle payload/volume must be > 0 and odometer >= 0".to_string(),
            });
        }

        let vehicle_id = storeos_kernel::types::UlidId::new().to_string();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO rider_vehicles (id, shop_id, registration_no, vehicle_type, max_payload_grams, max_volume_cm3, current_odometer_meters, is_active, version, created_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, 1, 1, ?, ?)",
                vec![
                    vehicle_id.clone().into(),
                    (&ctx.shop_id).into(),
                    reg.into(),
                    input.vehicle_type.to_string().into(),
                    input.max_payload_grams.into(),
                    input.max_volume_cm3.into(),
                    input.current_odometer_meters.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;

        let sql = format!("SELECT {VEHICLE_COLS} FROM rider_vehicles WHERE shop_id = ? AND id = ?");
        let row = store
            .query_one_opt(&sql, vec![(&ctx.shop_id).into(), vehicle_id.clone().into()])
            .await?
            .ok_or(TrackingModuleError::NotFound {
                entity: "vehicle",
                id: vehicle_id,
            })?;
        decode_vehicle_row(&row)
    }

    /// Monotonic odometer update (rejects regressions per fleet-tracking best practices).
    pub async fn update_odometer(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        vehicle_id: &str,
        new_odometer_meters: i64,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<VehicleDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "rider", "update")?;
        let cur = FleetRepository::find_vehicle_by_id(store, &ctx.shop_id, vehicle_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "vehicle",
                id: vehicle_id.to_string(),
            })?;
        if new_odometer_meters < cur.current_odometer_meters {
            return Err(EngineError::Validation {
                code: "ODOMETER_REGRESSION",
                message: format!(
                    "New odometer {new_odometer_meters}m cannot be lower than current {}m",
                    cur.current_odometer_meters
                ),
            });
        }
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE rider_vehicles
                 SET current_odometer_meters = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND current_odometer_meters <= ? AND deleted_at_ms IS NULL",
                vec![
                    new_odometer_meters.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    cur.id.clone().into(),
                    expected_version.into(),
                    new_odometer_meters.into(),
                ],
            )])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "vehicle", &cur.id)?;
        FleetRepository::find_vehicle_by_id(store, &ctx.shop_id, &cur.id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "vehicle",
                id: cur.id,
            }
            .into())
    }

    pub async fn start_shift(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: StartShiftInput,
        now_ms: i64,
    ) -> Result<RiderShiftDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "rider_shift", "create")?;
        ensure_self_rider_or_staff(ctx, &input.rider_id, "rider_shift", "create")?;
        if let Some(c) = input.start_coord {
            c.validate()?;
        }
        let rider = FleetRepository::find_rider_by_id(store, &ctx.shop_id, &input.rider_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "rider",
                id: input.rider_id.to_string(),
            })?;
        if rider.status != RiderStatus::Active {
            return Err(EngineError::Conflict {
                message: format!("Rider '{}' is not ACTIVE", rider.id),
            });
        }
        if rider.license_expiry_ms.is_some_and(|exp| exp <= now_ms) {
            return Err(EngineError::Validation {
                code: "EXPIRED_DRIVER_LICENSE",
                message: "Cannot start shift with an expired driver license".to_string(),
            });
        }
        if FleetRepository::find_active_shift_for_rider(store, &ctx.shop_id, &rider.id)
            .await?
            .is_some()
        {
            return Err(EngineError::Conflict {
                message: format!("Rider '{}' already has an active shift", rider.id),
            });
        }
        if let Some(ref vid) = input.vehicle_id {
            let veh = FleetRepository::find_vehicle_by_id(store, &ctx.shop_id, vid)
                .await?
                .ok_or_else(|| TrackingModuleError::NotFound {
                    entity: "vehicle",
                    id: vid.clone(),
                })?;
            if !veh.is_active {
                return Err(EngineError::Conflict {
                    message: format!("Vehicle '{}' is inactive", veh.id),
                });
            }
        }

        let shift_id = storeos_kernel::types::UlidId::new().to_string();
        let stmts = vec![
            SqlStmt::new(
                "INSERT INTO rider_shifts (id, shop_id, rider_id, vehicle_id, stock_location_id, shift_status, started_at_ms, start_lat_e7, start_lng_e7, version, created_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, 'ACTIVE', ?, ?, ?, 1, ?, ?)",
                vec![
                    shift_id.clone().into(),
                    (&ctx.shop_id).into(),
                    (&rider.id).into(),
                    input.vehicle_id.as_deref().map_or(SqlValue::Null, Into::into),
                    (&input.stock_location_id).into(),
                    now_ms.into(),
                    input.start_coord.map_or(SqlValue::Null, |c| SqlValue::Int(c.lat_e7)),
                    input.start_coord.map_or(SqlValue::Null, |c| SqlValue::Int(c.lng_e7)),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE riders SET shift_status = 'ONLINE', vehicle_id = COALESCE(?, vehicle_id), version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    input.vehicle_id.as_deref().map_or(SqlValue::Null, Into::into),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&rider.id).into(),
                    rider.version.into(),
                ],
            ),
        ];
        store.exec_batch_atomic(stmts).await?;
        let sql = format!("SELECT {SHIFT_COLS} FROM rider_shifts WHERE shop_id = ? AND id = ?");
        let row = store
            .query_one_opt(&sql, vec![(&ctx.shop_id).into(), shift_id.clone().into()])
            .await?
            .ok_or(TrackingModuleError::NotFound {
                entity: "rider_shift",
                id: shift_id,
            })?;
        decode_shift_row(&row)
    }

    pub async fn end_shift(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        shift_id: &str,
        now_ms: i64,
    ) -> Result<RiderShiftDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "rider_shift", "update")?;
        let shift = FleetRepository::find_shift_by_id(store, &ctx.shop_id, shift_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "rider_shift",
                id: shift_id.to_string(),
            })?;
        ensure_self_rider_or_staff(ctx, &shift.rider_id, "rider_shift", "update")?;
        if shift.shift_status != "ACTIVE" {
            return Err(EngineError::InvalidStateTransition {
                entity: "rider_shift",
                from: shift.shift_status,
                to: "ENDED".to_string(),
            });
        }
        let open_tasks =
            TasksRepository::count_active_tasks_for_rider(store, &ctx.shop_id, &shift.rider_id)
                .await?;
        if open_tasks > 0 {
            return Err(EngineError::Conflict {
                message: format!("Rider '{}' still has {open_tasks} open delivery task(s)", shift.rider_id),
            });
        }
        let rider = FleetRepository::find_rider_by_id(store, &ctx.shop_id, &shift.rider_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "rider",
                id: shift.rider_id.to_string(),
            })?;

        let res = store
            .exec_batch_atomic(vec![
                SqlStmt::new(
                    "UPDATE rider_shifts SET shift_status = 'ENDED', ended_at_ms = ?, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND version = ? AND shift_status = 'ACTIVE'",
                    vec![
                        now_ms.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        shift.id.clone().into(),
                        shift.version.into(),
                    ],
                ),
                SqlStmt::new(
                    "UPDATE riders SET shift_status = 'OFFLINE', version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND version = ?",
                    vec![
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&rider.id).into(),
                        rider.version.into(),
                    ],
                ),
            ])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "rider_shift", &shift.id)?;
        FleetRepository::find_shift_by_id(store, &ctx.shop_id, &shift.id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "rider_shift",
                id: shift.id,
            }
            .into())
    }
}
